use std::{
    collections::HashMap,
    sync::{Arc, OnceLock, RwLock, atomic::{AtomicU64, Ordering}},
    time::Duration,
};

use serde::{Deserialize, Serialize};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, broadcast, mpsc};
use uuid::Uuid;

/// PostgreSQL LISTEN/NOTIFY channel for cross-instance user WebSocket fan-out.
pub const LIVE_BUS_CHANNEL: &str = "miro_live_events";
const LIVE_BUS_MAX_PAYLOAD_BYTES: usize = 7_500;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(untagged)]
enum LiveBusEnvelope {
    Scoped(LiveBusScopedEnvelope),
    LegacyUser {
        origin: Uuid,
        user_id: Uuid,
        event: UserLiveEvent,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "scope", rename_all = "snake_case")]
enum LiveBusScopedEnvelope {
    User {
        origin: Uuid,
        user_id: Uuid,
        event: UserLiveEvent,
    },
    Storefront {
        origin: Uuid,
        event: StorefrontEvent,
    },
    OssCurator {
        origin: Uuid,
        event: OssCuratorEvent,
    },
}

/// Heartbeat interval kept well below Caddy's 2-minute idle timeout.
pub const WS_PING_INTERVAL: Duration = Duration::from_secs(25);
/// Disconnect unresponsive sockets that miss two consecutive heartbeats.
pub const WS_PONG_TIMEOUT: Duration = Duration::from_secs(60);
/// Default cap on concurrent WebSocket chat/live connections per app instance.
pub const DEFAULT_MAX_CONNECTIONS: usize = 2_000;

const COMMUNITY_CHANNEL_CAPACITY: usize = 256;
const ROOM_CHANNEL_CAPACITY: usize = 64;
const EXCHANGE_FEED_CAPACITY: usize = 128;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommunityEvent {
    Private { uid: Uuid, notice: String },
    NewMessage { id: Uuid },
    HideMessage { id: Uuid },
    Reset { generation: i64, enabled: bool },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ThreadEvent {
    Translated {id:Uuid,lang:String},
    NewMessage { id: Uuid, sender_id: Uuid },
    Typing { sender_id: Uuid, author: String },
    Read { reader_id: Uuid, read_at: String },
    Presence { viewers: usize },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum UserLiveEvent {
    FavoritesChanged,
    CartSync {
        slugs: Vec<String>,
    },
    UnreadSync {
        dm_unread: i64,
        forum_unread: i64,
        exchange_active: i64,
        inbox_unread: i64,
    },
    ToastNotice {
        kind: String,
        title: String,
        href: String,
    },
    InboxBump {
        thread_id: String,
        module_title: String,
        excerpt: String,
        updated_at: String,
        unread: bool,
    },
    ImportProgress {
        batch: String,
        total: i64,
        processed: i64,
        saved: i64,
        queued: i64,
        cancelled: i64,
        warnings: i64,
        media_imported: i64,
        media_total: i64,
        percent: i64,
        started_at: Option<i64>,
        last_title: String,
        last_phase: String,
        last_module: Option<String>,
        last_notice: String,
        #[serde(default)]
        ai_seo_done: i64,
        #[serde(default)]
        ai_seo_total: i64,
    },
    ImportFinished {
        batch: String,
        total: i64,
        saved: i64,
        cancelled: i64,
        warnings: i64,
        media_imported: i64,
    },
    ImportSourceUpdated {
        id: String,
        address: String,
        phase: String,
        proved: bool,
        reason: String,
    },
    VcsSyncUpdated {
        module_id: String,
        repo_slug: String,
        tag: String,
        scan_status: String,
        docs_synced: usize,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum StorefrontEvent {
    ModulePublished {
        slug: String,
        title: String,
    },
    ItemChanged { slug: String, revision: String },
    CatalogUpdated {
        epoch: u64,
    },
}

/// Pre-serialized broadcast item for zero per-subscriber JSON encoding + `Last-Event-ID` support.
#[derive(Clone, Debug)]
pub struct StorefrontBroadcast {
    pub seq: u64,
    pub payload: Arc<str>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum OssCuratorEvent {
    AutopilotCycleFinished {
        outcome: String,
        topic: String,
        candidates_scanned: i32,
    },
    DraftUpdated {
        id: String,
        status: String,
    },
    ClaimUpdated {
        id: String,
        status: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ExchangeFeedEvent {
    TaskCreated {
        slug: String,
        title: String,
        category: String,
        budget_label: String,
        oc_version: String,
        is_urgent: bool,
    },
    BidCountUpdated {
        slug: String,
        bids_count: i32,
    },
    TaskClosed {
        slug: String,
        status: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ExchangeTaskEvent {
    Translated{lang:String},
    BidAdded {
        id: String,
        executor_name: String,
        executor_pro: bool,
        price: String,
        days: i32,
        pitch: String,
        is_boosted: bool,
        created_at: String,
        bids_count: i32,
    },
    StatusChanged {
        status: String,
        deal_url: Option<String>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ExchangeDealEvent {
    Translated{id:Uuid,lang:String,body:String},
    MessageAdded {
        rendered: String,
        id: String,
        sender_id: String,
        sender_name: String,
        body: String,
        milestone_id: Option<String>,
        origin_channel: String,
        contact_leak_flagged: bool,
        written_at: String,
    },
    MilestoneUpdated {
        milestone_id: String,
        position: i32,
        status: String,
        ocmod_scan_status: String,
        ocmod_scan_summary: String,
        deliverable_archive_name: String,
        deal_status: String,
        payment_hold_status: String,
    },
    Presence {
        viewers: usize,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ForumTopicEvent {
    PostAdded {
        id: String,
        author: String,
        author_initial: String,
        photo: String,
        author_role: String,
        html: String,
        date: String,
        is_ai_helper: bool,
        reply_to_post_id: String,
        quoted_excerpt: String,
        quoted_author: String,
        count: i32,
    },
    SolutionMarked {
        post_id: String,
        author: String,
        excerpt: String,
    },
    VoteUpdated {
        post_id: Option<String>,
        votes: i32,
    },
    Typing {
        sender_id: Uuid,
        author: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum OrderEvent {
    StatusChanged {
        order_id: String,
        status: String,
        paid: bool,
        receipt_pending: bool,
        activation: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AutopublishEvent {
    OutboxUpdated {
        id: String,
        channel_label: String,
        provider: String,
        source_kind: String,
        status: String,
        external_url: String,
        last_error: String,
    },
    DzenFeedFetched {
        fetched_at: String,
        user_agent: String,
        items_count: usize,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum VideoGatewayEvent {
    JobProgress {
        job_id: String,
        uploader_id: String,
        module_id: String,
        provider: String,
        ownership_mode: String,
        status: String,
        progress_pct: i16,
        embed_url: String,
        public_url: String,
        last_error: String,
    },
    ModerationQueueChanged {
        pending_count: i64,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum EditorialEvent {
    DraftChanged {
        draft_id: String,
        nomination_kind: String,
        title: String,
        status: String,
        version: i32,
        decided_via: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum NewsroomEvent {
    RunUpdated {
        run_id: String,
        phase: String,
        status: String,
        note: String,
        has_active: bool,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum OpsEvent {
    Updated {
        source: String,
        entity_id: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum NewsletterEvent {
    Updated {
        source: String,
        entity_id: String,
    },
}

type RoomMap<T> = RwLock<HashMap<Uuid, broadcast::Sender<T>>>;

/// In-process low-latency WebSocket pub/sub hub for community chat, DM threads,
/// per-user live inbox counters, Exchange Escrow Deal Rooms, Forum topics, Orders,
/// Autopublisher outbox, Hybrid Video Gateway live progress, and AI Editorial MAX approvals.
///
/// Reuses `tokio::sync::broadcast` with deterministic RAII room cleanup so idle rooms
/// never retain memory after all participants disconnect.
pub struct ChatHub {
    community: broadcast::Sender<CommunityEvent>,
    exchange_feed: broadcast::Sender<ExchangeFeedEvent>,
    storefront: broadcast::Sender<StorefrontBroadcast>,
    storefront_seq: AtomicU64,
    oss_curator_admin: broadcast::Sender<Arc<str>>,
    autopublish: broadcast::Sender<AutopublishEvent>,
    video_admin: broadcast::Sender<VideoGatewayEvent>,
    editorial_admin: broadcast::Sender<EditorialEvent>,
    newsroom_admin: broadcast::Sender<NewsroomEvent>,
    newsletter_admin: broadcast::Sender<NewsletterEvent>,
    ops_admin: broadcast::Sender<OpsEvent>,
    threads: RoomMap<ThreadEvent>,
    participants: RwLock<HashMap<Uuid, HashMap<Uuid, usize>>>,
    user_live: RoomMap<UserLiveEvent>,
    exchange_tasks: RoomMap<ExchangeTaskEvent>,
    exchange_deals: RoomMap<ExchangeDealEvent>,
    forum_topics: RoomMap<ForumTopicEvent>,
    orders: RoomMap<OrderEvent>,
    video_users: RoomMap<VideoGatewayEvent>,
    slots: Arc<Semaphore>,
    instance_id: Uuid,
    pg_live_tx: OnceLock<mpsc::Sender<String>>,
}

impl ChatHub {
    pub fn new(max_connections: usize) -> Self {
        let cap = max_connections.clamp(64, 20_000);
        let (community, _) = broadcast::channel(COMMUNITY_CHANNEL_CAPACITY);
        let (exchange_feed, _) = broadcast::channel(EXCHANGE_FEED_CAPACITY);
        let (storefront, _) = broadcast::channel(EXCHANGE_FEED_CAPACITY);
        let (oss_curator_admin, _) = broadcast::channel(ROOM_CHANNEL_CAPACITY);
        let (autopublish, _) = broadcast::channel(ROOM_CHANNEL_CAPACITY);
        let (video_admin, _) = broadcast::channel(ROOM_CHANNEL_CAPACITY);
        let (editorial_admin, _) = broadcast::channel(ROOM_CHANNEL_CAPACITY);
        let (newsroom_admin, _) = broadcast::channel(ROOM_CHANNEL_CAPACITY);
        let (newsletter_admin, _) = broadcast::channel(ROOM_CHANNEL_CAPACITY);
        let (ops_admin, _) = broadcast::channel(ROOM_CHANNEL_CAPACITY);
        Self {
            community,
            exchange_feed,
            storefront,
            storefront_seq: AtomicU64::new(0),
            oss_curator_admin,
            autopublish,
            video_admin,
            editorial_admin,
            newsroom_admin,
            newsletter_admin,
            ops_admin,
            threads: RwLock::new(HashMap::new()),
            participants: RwLock::default(),
            user_live: RwLock::new(HashMap::new()),
            exchange_tasks: RwLock::new(HashMap::new()),
            exchange_deals: RwLock::new(HashMap::new()),
            forum_topics: RwLock::new(HashMap::new()),
            orders: RwLock::new(HashMap::new()),
            video_users: RwLock::new(HashMap::new()),
            slots: Arc::new(Semaphore::new(cap)),
            instance_id: Uuid::now_v7(),
            pg_live_tx: OnceLock::new(),
        }
    }

    pub fn from_env() -> Self {
        let cap = std::env::var("CHAT_WS_MAX_CONNECTIONS")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(DEFAULT_MAX_CONNECTIONS);
        Self::new(cap)
    }

    /// Acquires a bounded WebSocket slot without blocking. Returns `None` at capacity
    /// so callers can return 503 and let clients transparently fall back to HTTP polling.
    pub fn acquire_slot(&self) -> Option<OwnedSemaphorePermit> {
        Arc::clone(&self.slots).try_acquire_owned().ok()
    }

    pub fn available_slots(&self) -> usize {
        self.slots.available_permits()
    }

    fn subscribe_map<T: Clone>(map: &RoomMap<T>, id: Uuid) -> broadcast::Receiver<T> {
        let mut guard = map
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let tx = guard
            .entry(id)
            .or_insert_with(|| broadcast::channel(ROOM_CHANNEL_CAPACITY).0);
        tx.subscribe()
    }

    fn publish_map<T: Clone>(map: &RoomMap<T>, id: Uuid, event: T) {
        let tx = {
            let guard = map
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard.get(&id).cloned()
        };
        if let Some(tx) = tx {
            let _ = tx.send(event);
        }
    }

    fn cleanup_map<T: Clone>(map: &RoomMap<T>, id: Uuid) -> Option<broadcast::Sender<T>> {
        let mut guard = map
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if guard.get(&id).is_some_and(|tx| tx.receiver_count() == 0) {
            guard.remove(&id);
            None
        } else {
            guard.get(&id).cloned()
        }
    }

    fn receiver_count_map<T: Clone>(map: &RoomMap<T>, id: Uuid) -> usize {
        map.read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(&id)
            .map_or(0, broadcast::Sender::receiver_count)
    }

    fn len_map<T: Clone>(map: &RoomMap<T>) -> usize {
        map.read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .len()
    }

    // ---- Community Chat ----

    pub fn subscribe_community(&self) -> broadcast::Receiver<CommunityEvent> {
        self.community.subscribe()
    }

    pub fn notify_member(&self,uid:Uuid,notice:&str){let _=self.community.send(CommunityEvent::Private{uid,notice:notice.to_owned()});}
    pub fn publish_community_message(&self, id: Uuid) {
        let _ = self.community.send(CommunityEvent::NewMessage { id });
    }

    pub fn publish_community_hide(&self, id: Uuid) {
        let _ = self.community.send(CommunityEvent::HideMessage { id });
    }

    pub fn publish_community_reset(&self, generation: i64, enabled: bool) {
        let _ = self
            .community
            .send(CommunityEvent::Reset { generation, enabled });
    }

    // ---- AI Editorial Admin Live Stream ----

    pub fn subscribe_editorial_admin(&self) -> broadcast::Receiver<EditorialEvent> {
        self.editorial_admin.subscribe()
    }

    pub fn publish_editorial_admin(&self, event: EditorialEvent) {
        let _ = self.editorial_admin.send(event);
    }

    // ---- Newsroom Admin Live SSE Stream ----

    pub fn subscribe_newsroom_admin(&self) -> broadcast::Receiver<NewsroomEvent> {
        self.newsroom_admin.subscribe()
    }

    pub fn publish_newsroom_admin(&self, event: NewsroomEvent) {
        let _ = self.newsroom_admin.send(event);
    }

    // ---- Newsletter Admin Live SSE Stream ----

    pub fn subscribe_ops_admin(&self) -> broadcast::Receiver<OpsEvent> {
        self.ops_admin.subscribe()
    }

    pub fn publish_ops_admin(&self, event: OpsEvent) {
        let _ = self.ops_admin.send(event);
    }

    pub fn subscribe_newsletter_admin(&self) -> broadcast::Receiver<NewsletterEvent> {
        self.newsletter_admin.subscribe()
    }

    pub fn publish_newsletter_admin(&self, event: NewsletterEvent) {
        let _ = self.newsletter_admin.send(event);
    }

    // ---- Direct Message Threads (/messages/ws/{thread}) ----

    pub fn subscribe_thread(self: &Arc<Self>, thread_id: Uuid, user: Uuid) -> ThreadSubscription {
        *self.participants.write().unwrap_or_else(|e|e.into_inner()).entry(thread_id).or_default().entry(user).or_default()+=1;
        let rx = Self::subscribe_map(&self.threads, thread_id);
        ThreadSubscription {
            user,
            hub: Arc::clone(self),
            thread_id,
            rx: Some(rx),
        }
    }

    pub fn translated(&self,thread:Uuid,id:Uuid,lang:String){
        Self::publish_map(&self.threads,thread,ThreadEvent::Translated{id,lang});
    }

    pub fn publish_thread_message(&self, thread_id: Uuid, id: Uuid, sender_id: Uuid) {
        Self::publish_map(&self.threads, thread_id, ThreadEvent::NewMessage { id, sender_id });
    }

    pub fn publish_thread_typing(&self, thread_id: Uuid, sender_id: Uuid, author: String) {
        Self::publish_map(&self.threads, thread_id, ThreadEvent::Typing { sender_id, author });
    }

    pub fn publish_thread_read(&self, thread_id: Uuid, reader_id: Uuid, read_at: String) {
        Self::publish_map(&self.threads, thread_id, ThreadEvent::Read { reader_id, read_at });
    }

    pub fn publish_thread_presence(&self, thread_id: Uuid) {
        let viewers = self.thread_viewers(thread_id);
        if viewers > 0 {
            Self::publish_map(&self.threads, thread_id, ThreadEvent::Presence { viewers });
        }
    }

    pub fn thread_viewers(&self, thread_id: Uuid) -> usize {
        self.participants.read().unwrap_or_else(|e|e.into_inner()).get(&thread_id).map_or(0,HashMap::len)
    }

    pub fn active_threads(&self) -> usize {
        Self::len_map(&self.threads)
    }

    fn cleanup_thread(&self, thread_id: Uuid, user:Uuid) {
        {
            let mut rooms=self.participants.write().unwrap_or_else(|e|e.into_inner());
            if let Some(room)=rooms.get_mut(&thread_id){
                if let Some(n)=room.get_mut(&user){
                    *n-=1;
                    if *n==0{room.remove(&user);}
                }
                if room.is_empty(){rooms.remove(&thread_id);}
            }
        }
        if let Some(tx) = Self::cleanup_map(&self.threads, thread_id) {
            let viewers = self.thread_viewers(thread_id);
            if viewers > 0 {
                let _ = tx.send(ThreadEvent::Presence { viewers });
            }
        }
    }

    // ---- Authenticated User Live Channel (/ws/live) ----

    pub fn subscribe_user_live(self: &Arc<Self>, user_id: Uuid) -> RoomSubscription<UserLiveEvent> {
        let rx = Self::subscribe_map(&self.user_live, user_id);
        RoomSubscription {
            rx: Some(rx),
            cleanup: Some(Box::new({
                let hub = Arc::clone(self);
                move || {
                    Self::cleanup_map(&hub.user_live, user_id);
                }
            })),
        }
    }

    /// Attaches a 25ms-batched `pg_notify('miro_live_events', ...)` broadcaster
    /// so user live events (favorites, unread counters, import progress, toasts)
    /// propagate across all running app instances without Redis.
    pub fn attach_pg_live_bus(&self, db: sqlx::PgPool) {
        let (tx, mut rx) = mpsc::channel::<String>(512);
        if self.pg_live_tx.set(tx).is_err() {
            return;
        }
        tokio::spawn(async move {
            let mut batch: Vec<String> = Vec::with_capacity(64);
            while let Some(first) = rx.recv().await {
                batch.clear();
                batch.push(first);
                tokio::time::sleep(Duration::from_millis(25)).await;
                while batch.len() < 64 {
                    match rx.try_recv() {
                        Ok(item) => batch.push(item),
                        Err(_) => break,
                    }
                }
                let _ = sqlx::query("SELECT pg_notify($1, p) FROM UNNEST($2::text[]) AS p")
                    .bind(LIVE_BUS_CHANNEL)
                    .bind(&batch)
                    .execute(&db)
                    .await;
            }
        });
    }

    fn send_pg_bus(&self, envelope: &LiveBusScopedEnvelope) {
        if let Some(tx) = self.pg_live_tx.get()
            && let Ok(json) = serde_json::to_string(envelope)
            && json.len() <= LIVE_BUS_MAX_PAYLOAD_BYTES
        {
            let _ = tx.try_send(json);
        }
    }

    pub(crate) fn emit_storefront_local(&self, event: &StorefrontEvent) {
        let seq = self.storefront_seq.fetch_add(1, Ordering::AcqRel) + 1;
        let payload: Arc<str> = Arc::from(
            serde_json::to_string(event).unwrap_or_else(|_| "{}".to_owned()),
        );
        let _ = self.storefront.send(StorefrontBroadcast { seq, payload });
    }

    fn emit_oss_curator_local(&self, event: &OssCuratorEvent) {
        let payload: Arc<str> = Arc::from(
            serde_json::to_string(event).unwrap_or_else(|_| "{}".to_owned()),
        );
        let _ = self.oss_curator_admin.send(payload);
    }

    pub fn apply_remote_live_event(&self, payload: &str) -> bool {
        let Ok(env) = serde_json::from_str::<LiveBusEnvelope>(payload) else {
            return false;
        };
        match env {
            LiveBusEnvelope::LegacyUser { origin, user_id, event }
            | LiveBusEnvelope::Scoped(LiveBusScopedEnvelope::User { origin, user_id, event }) => {
                if origin == self.instance_id {
                    return false;
                }
                Self::publish_map(&self.user_live, user_id, event);
                true
            }
            LiveBusEnvelope::Scoped(LiveBusScopedEnvelope::Storefront { origin, event }) => {
                if origin == self.instance_id {
                    return false;
                }
                self.emit_storefront_local(&event);
                true
            }
            LiveBusEnvelope::Scoped(LiveBusScopedEnvelope::OssCurator { origin, event }) => {
                if origin == self.instance_id {
                    return false;
                }
                self.emit_oss_curator_local(&event);
                true
            }
        }
    }

    pub fn publish_user_live(&self, user_id: Uuid, event: UserLiveEvent) {
        self.send_pg_bus(&LiveBusScopedEnvelope::User {
            origin: self.instance_id,
            user_id,
            event: event.clone(),
        });
        Self::publish_map(&self.user_live, user_id, event);
    }

    pub fn active_user_live_rooms(&self) -> usize {
        Self::len_map(&self.user_live)
    }

    pub fn is_user_live_online(&self, user_id: Uuid) -> bool {
        let map = self.user_live.read().unwrap_or_else(|e| e.into_inner());
        map.get(&user_id).is_some_and(|room| room.receiver_count() > 0)
    }

    // ---- Exchange Public Feed (/exchange/ws/feed) ----

    pub fn subscribe_exchange_feed(&self) -> broadcast::Receiver<ExchangeFeedEvent> {
        self.exchange_feed.subscribe()
    }

    pub fn subscribe_storefront(&self) -> broadcast::Receiver<StorefrontBroadcast> {
        self.storefront.subscribe()
    }

    pub fn current_storefront_seq(&self) -> u64 {
        self.storefront_seq.load(Ordering::Acquire)
    }

    pub fn publish_storefront(&self, event: StorefrontEvent) {
        self.send_pg_bus(&LiveBusScopedEnvelope::Storefront {
            origin: self.instance_id,
            event: event.clone(),
        });
        self.emit_storefront_local(&event);
    }

    pub fn subscribe_oss_curator(&self) -> broadcast::Receiver<Arc<str>> {
        self.oss_curator_admin.subscribe()
    }

    pub fn publish_oss_curator(&self, event: OssCuratorEvent) {
        self.send_pg_bus(&LiveBusScopedEnvelope::OssCurator {
            origin: self.instance_id,
            event: event.clone(),
        });
        self.emit_oss_curator_local(&event);
    }

    pub fn publish_exchange_feed(&self, event: ExchangeFeedEvent) {
        let _ = self.exchange_feed.send(event);
    }

    // ---- Exchange Task Room (/exchange/ws/tasks/{id}) ----

    pub fn subscribe_exchange_task(
        self: &Arc<Self>,
        task_id: Uuid,
    ) -> RoomSubscription<ExchangeTaskEvent> {
        let rx = Self::subscribe_map(&self.exchange_tasks, task_id);
        RoomSubscription {
            rx: Some(rx),
            cleanup: Some(Box::new({
                let hub = Arc::clone(self);
                move || {
                    Self::cleanup_map(&hub.exchange_tasks, task_id);
                }
            })),
        }
    }

    pub fn publish_exchange_task(&self, task_id: Uuid, event: ExchangeTaskEvent) {
        Self::publish_map(&self.exchange_tasks, task_id, event);
    }

    pub fn active_exchange_tasks(&self) -> usize {
        Self::len_map(&self.exchange_tasks)
    }

    // ---- Exchange Escrow Deal Room (/exchange/ws/deals/{id}) ----

    pub fn subscribe_exchange_deal(
        self: &Arc<Self>,
        deal_id: Uuid,
    ) -> RoomSubscription<ExchangeDealEvent> {
        let rx = Self::subscribe_map(&self.exchange_deals, deal_id);
        let viewers = Self::receiver_count_map(&self.exchange_deals, deal_id);
        Self::publish_map(&self.exchange_deals, deal_id, ExchangeDealEvent::Presence { viewers });
        RoomSubscription {
            rx: Some(rx),
            cleanup: Some(Box::new({
                let hub = Arc::clone(self);
                move || {
                    if let Some(tx) = Self::cleanup_map(&hub.exchange_deals, deal_id) {
                        let viewers = tx.receiver_count();
                        if viewers > 0 {
                            let _ = tx.send(ExchangeDealEvent::Presence { viewers });
                        }
                    }
                }
            })),
        }
    }

    pub fn publish_exchange_deal(&self, deal_id: Uuid, event: ExchangeDealEvent) {
        Self::publish_map(&self.exchange_deals, deal_id, event);
    }

    pub fn active_exchange_deals(&self) -> usize {
        Self::len_map(&self.exchange_deals)
    }

    // ---- Forum Topic Live Stream (/forum/ws/topics/{id}) ----

    pub fn subscribe_forum_topic(
        self: &Arc<Self>,
        topic_id: Uuid,
    ) -> RoomSubscription<ForumTopicEvent> {
        let rx = Self::subscribe_map(&self.forum_topics, topic_id);
        RoomSubscription {
            rx: Some(rx),
            cleanup: Some(Box::new({
                let hub = Arc::clone(self);
                move || {
                    Self::cleanup_map(&hub.forum_topics, topic_id);
                }
            })),
        }
    }

    pub fn publish_forum_topic(&self, topic_id: Uuid, event: ForumTopicEvent) {
        Self::publish_map(&self.forum_topics, topic_id, event);
    }

    pub fn active_forum_topics(&self) -> usize {
        Self::len_map(&self.forum_topics)
    }

    // ---- Order / Escrow Status Live Stream (/account/orders/ws/{id}) ----

    pub fn subscribe_order(self: &Arc<Self>, order_id: Uuid) -> RoomSubscription<OrderEvent> {
        let rx = Self::subscribe_map(&self.orders, order_id);
        RoomSubscription {
            rx: Some(rx),
            cleanup: Some(Box::new({
                let hub = Arc::clone(self);
                move || {
                    Self::cleanup_map(&hub.orders, order_id);
                }
            })),
        }
    }

    pub fn publish_order(&self, order_id: Uuid, event: OrderEvent) {
        Self::publish_map(&self.orders, order_id, event);
    }

    pub fn active_orders(&self) -> usize {
        Self::len_map(&self.orders)
    }

    // ---- Autopublisher & Hybrid Video Gateway Live Streams ----

    pub fn subscribe_autopublish(&self) -> broadcast::Receiver<AutopublishEvent> {
        self.autopublish.subscribe()
    }

    pub fn publish_autopublish(&self, event: AutopublishEvent) {
        let _ = self.autopublish.send(event);
    }

    pub fn subscribe_video_admin(&self) -> broadcast::Receiver<VideoGatewayEvent> {
        self.video_admin.subscribe()
    }

    pub fn publish_video_admin(&self, event: VideoGatewayEvent) {
        let _ = self.video_admin.send(event);
    }

    pub fn subscribe_video_user(
        self: &Arc<Self>,
        user_id: Uuid,
    ) -> RoomSubscription<VideoGatewayEvent> {
        let rx = Self::subscribe_map(&self.video_users, user_id);
        RoomSubscription {
            rx: Some(rx),
            cleanup: Some(Box::new({
                let hub = Arc::clone(self);
                move || {
                    Self::cleanup_map(&hub.video_users, user_id);
                }
            })),
        }
    }

    pub fn publish_video_user(&self, user_id: Uuid, event: VideoGatewayEvent) {
        Self::publish_map(&self.video_users, user_id, event);
    }

    pub fn active_video_users(&self) -> usize {
        Self::len_map(&self.video_users)
    }
}

pub struct ThreadSubscription {
    user:Uuid,
    hub: Arc<ChatHub>,
    thread_id: Uuid,
    rx: Option<broadcast::Receiver<ThreadEvent>>,
}

impl ThreadSubscription {
    pub async fn recv(&mut self) -> Result<ThreadEvent, broadcast::error::RecvError> {
        match self.rx.as_mut() {
            Some(rx) => rx.recv().await,
            None => Err(broadcast::error::RecvError::Closed),
        }
    }
}

impl Drop for ThreadSubscription {
    fn drop(&mut self) {
        // Drop the receiver before checking receiver_count() so the room entry is
        // deterministically pruned when the last participant disconnects.
        self.rx.take();
        self.hub.cleanup_thread(self.thread_id,self.user);
    }
}

pub struct RoomSubscription<T> {
    rx: Option<broadcast::Receiver<T>>,
    cleanup: Option<Box<dyn FnOnce() + Send + Sync>>,
}

impl<T: Clone> RoomSubscription<T> {
    pub async fn recv(&mut self) -> Result<T, broadcast::error::RecvError> {
        match self.rx.as_mut() {
            Some(rx) => rx.recv().await,
            None => Err(broadcast::error::RecvError::Closed),
        }
    }
}

impl<T> Drop for RoomSubscription<T> {
    fn drop(&mut self) {
        self.rx.take();
        if let Some(cleanup) = self.cleanup.take() {
            cleanup();
        }
    }
}


/// Background listener bridging `miro_live_events` PostgreSQL NOTIFY messages
/// into local WebSocket rooms across multiple application processes.
pub async fn live_bus_listener(state: crate::state::AppState) {
    use sqlx::postgres::PgListener;
    state.chat_hub.attach_pg_live_bus(state.db.clone());
    loop {
        if let Ok(mut listener) = PgListener::connect(&state.config.database_url).await
            && listener.listen(LIVE_BUS_CHANNEL).await.is_ok()
        {
            while let Ok(Some(notif)) = listener.try_recv().await {
                state.chat_hub.apply_remote_live_event(notif.payload());
            }
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn community_broadcast_delivers_events() {
        let hub = Arc::new(ChatHub::new(64));
        let mut rx = hub.subscribe_community();
        let msg_id = Uuid::now_v7();
        hub.publish_community_message(msg_id);
        hub.publish_community_hide(msg_id);
        hub.publish_community_reset(3, true);

        assert_eq!(rx.recv().await.unwrap(), CommunityEvent::NewMessage { id: msg_id });
        assert_eq!(rx.recv().await.unwrap(), CommunityEvent::HideMessage { id: msg_id });
        assert_eq!(
            rx.recv().await.unwrap(),
            CommunityEvent::Reset {
                generation: 3,
                enabled: true
            }
        );
    }

    #[tokio::test]
    async fn thread_subscription_cleans_up_empty_rooms_on_drop() {
        let hub = Arc::new(ChatHub::new(64));
        let thread = Uuid::now_v7();
        let sender = Uuid::now_v7();
        let msg_id = Uuid::now_v7();

        let mut sub1 = hub.subscribe_thread(thread,sender);
        let same=hub.subscribe_thread(thread,sender);
        assert_eq!(hub.thread_viewers(thread),1);
        let mut sub2 = hub.subscribe_thread(thread,Uuid::now_v7());
        assert_eq!(hub.active_threads(), 1);
        assert_eq!(hub.thread_viewers(thread), 2);

        hub.publish_thread_message(thread, msg_id, sender);
        assert_eq!(
            sub1.recv().await.unwrap(),
            ThreadEvent::NewMessage {
                id: msg_id,
                sender_id: sender
            }
        );
        assert_eq!(
            sub2.recv().await.unwrap(),
            ThreadEvent::NewMessage {
                id: msg_id,
                sender_id: sender
            }
        );

        hub.publish_thread_read(thread, sender, "12:04".into());
        assert_eq!(
            sub1.recv().await.unwrap(),
            ThreadEvent::Read {
                reader_id: sender,
                read_at: "12:04".into()
            }
        );

        drop(same);
        drop(sub1);
        assert_eq!(hub.active_threads(), 1);
        assert_eq!(hub.thread_viewers(thread), 1);
        drop(sub2);
        assert_eq!(hub.active_threads(), 0);
    }

    #[tokio::test]
    async fn new_ws_hub_rooms_deliver_and_cleanup_on_drop() {
        let hub = Arc::new(ChatHub::new(64));
        let user_id = Uuid::now_v7();
        let task_id = Uuid::now_v7();
        let deal_id = Uuid::now_v7();
        let topic_id = Uuid::now_v7();
        let order_id = Uuid::now_v7();

        let mut u_sub = hub.subscribe_user_live(user_id);
        let mut t_sub = hub.subscribe_exchange_task(task_id);
        let mut d_sub = hub.subscribe_exchange_deal(deal_id);
        let mut f_sub = hub.subscribe_forum_topic(topic_id);
        let mut o_sub = hub.subscribe_order(order_id);
        let mut feed_sub = hub.subscribe_exchange_feed();

        assert_eq!(hub.active_user_live_rooms(), 1);
        assert_eq!(hub.active_exchange_tasks(), 1);
        assert_eq!(hub.active_exchange_deals(), 1);
        assert_eq!(hub.active_forum_topics(), 1);
        assert_eq!(hub.active_orders(), 1);

        // Drain initial deal presence frame
        assert_eq!(d_sub.recv().await.unwrap(), ExchangeDealEvent::Presence { viewers: 1 });

        hub.publish_user_live(
            user_id,
            UserLiveEvent::UnreadSync {
                dm_unread: 3,
                forum_unread: 1,
                exchange_active: 2,
                inbox_unread: 0,
            },
        );
        assert_eq!(
            u_sub.recv().await.unwrap(),
            UserLiveEvent::UnreadSync {
                dm_unread: 3,
                forum_unread: 1,
                exchange_active: 2,
                inbox_unread: 0,
            }
        );

        hub.publish_exchange_feed(ExchangeFeedEvent::BidCountUpdated {
            slug: "task-1".into(),
            bids_count: 4,
        });
        assert_eq!(
            feed_sub.recv().await.unwrap(),
            ExchangeFeedEvent::BidCountUpdated {
                slug: "task-1".into(),
                bids_count: 4,
            }
        );

        hub.publish_exchange_task(
            task_id,
            ExchangeTaskEvent::StatusChanged {
                status: "in_deal".into(),
                deal_url: Some("/exchange/deals/1".into()),
            },
        );
        assert!(matches!(t_sub.recv().await.unwrap(), ExchangeTaskEvent::StatusChanged { .. }));

        hub.publish_forum_topic(
            topic_id,
            ForumTopicEvent::VoteUpdated {
                post_id: None,
                votes: 7,
            },
        );
        assert_eq!(
            f_sub.recv().await.unwrap(),
            ForumTopicEvent::VoteUpdated {
                post_id: None,
                votes: 7,
            }
        );

        hub.publish_order(
            order_id,
            OrderEvent::StatusChanged {
                order_id: order_id.to_string(),
                status: "paid".into(),
                paid: true,
                receipt_pending: false,
                activation: String::new(),
            },
        );
        assert!(matches!(o_sub.recv().await.unwrap(), OrderEvent::StatusChanged { paid: true, .. }));

        drop(u_sub);
        drop(t_sub);
        drop(d_sub);
        drop(f_sub);
        drop(o_sub);

        assert_eq!(hub.active_user_live_rooms(), 0);
        assert_eq!(hub.active_exchange_tasks(), 0);
        assert_eq!(hub.active_exchange_deals(), 0);
        assert_eq!(hub.active_forum_topics(), 0);
        assert_eq!(hub.active_orders(), 0);
    }

    #[test]
    fn connection_cap_enforced_and_released() {
        let hub = ChatHub::new(64);
        let mut permits = Vec::new();
        for _ in 0..64 {
            permits.push(hub.acquire_slot().expect("slot within cap"));
        }
        assert!(hub.acquire_slot().is_none());
        assert_eq!(hub.available_slots(), 0);
        permits.pop();
        assert_eq!(hub.available_slots(), 1);
        assert!(hub.acquire_slot().is_some());
    }

    #[tokio::test]
    async fn autopublish_and_video_gateway_streams_deliver_and_cleanup() {
        let hub = Arc::new(ChatHub::new(64));
        let uid = Uuid::now_v7();

        let mut ap_sub = hub.subscribe_autopublish();
        let mut va_sub = hub.subscribe_video_admin();
        let mut vu_sub = hub.subscribe_video_user(uid);
        assert_eq!(hub.active_video_users(), 1);

        hub.publish_autopublish(AutopublishEvent::DzenFeedFetched {
            fetched_at: "14:25".into(),
            user_agent: "ZenCrawler".into(),
            items_count: 12,
        });
        assert!(matches!(
            ap_sub.recv().await.unwrap(),
            AutopublishEvent::DzenFeedFetched { items_count: 12, .. }
        ));

        let job_evt = VideoGatewayEvent::JobProgress {
            job_id: Uuid::now_v7().to_string(),
            uploader_id: uid.to_string(),
            module_id: String::new(),
            provider: "vk_video".into(),
            ownership_mode: "platform_pool".into(),
            status: "awaiting_moderation".into(),
            progress_pct: 100,
            embed_url: "https://vk.com/video_ext.php?oid=-1&id=2&hd=2".into(),
            public_url: "https://vkvideo.ru/video-1_2".into(),
            last_error: String::new(),
        };
        hub.publish_video_user(uid, job_evt.clone());
        hub.publish_video_admin(job_evt);
        assert!(matches!(
            vu_sub.recv().await.unwrap(),
            VideoGatewayEvent::JobProgress { progress_pct: 100, .. }
        ));
        assert!(matches!(
            va_sub.recv().await.unwrap(),
            VideoGatewayEvent::JobProgress { progress_pct: 100, .. }
        ));

        drop(vu_sub);
        assert_eq!(hub.active_video_users(), 0);
    }
}
