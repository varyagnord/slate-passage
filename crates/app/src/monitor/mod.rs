//! HTTP observations contain only bounded categories and verified public paths.
pub mod admin;
pub mod worker;
use crate::state::AppState;
use axum::{
    extract::{Request, State},
    http::header,
    middleware::Next,
    response::Response,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{
        LazyLock, OnceLock, RwLock,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::{
    fs,
    io::AsyncWriteExt,
    sync::{mpsc, oneshot},
};
use uuid::Uuid;

pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}
pub fn root() -> PathBuf {
    std::env::var_os("MONITOR_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| "storage/monitor".into())
}
pub async fn atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_extension(format!("{}.tmp", Uuid::new_v4()));
    let result = async {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)
            .await?;
        file.write_all(bytes).await?;
        file.sync_data().await?;
        fs::rename(&tmp, path).await
    }
    .await;
    if let Err(e) = result {
        let _ = fs::remove_file(tmp).await;
        return Err(e);
    }
    Ok(())
}
#[derive(Clone, Copy)]
pub struct Cause(pub &'static str);
#[derive(Clone, Copy)]
pub struct RequestId(pub Uuid);
pub fn operation(path: &str, method: &str, docs: bool) -> &'static str {
    let mut parts = path.trim_matches('/').split('/');
    let mut first = parts.next().unwrap_or("");
    if crate::i18n::is_supported(first) {
        first = parts.next().unwrap_or("");
    }
    let second = parts.next().unwrap_or("");
    let third = parts.next().unwrap_or("");
    match (first, second, third) {
        ("readyz", _, _) => "Проверка доступности",
        ("static" | "media", _, _) => "Файлы витрины",
        ("webhooks", _, _) => "Платёжное уведомление",
        ("module", _, "download") => "Скачивание модуля",
        ("checkout", _, _) | ("account", "orders", _) if method == "POST" => "Оформление оплаты",
        ("checkout", _, _) => "Форма заказа",
        ("account", "orders", _) => "Просмотр заказа",
        ("auth", "email-confirm" | "email", _) => "Переход из письма",
        ("auth", _, "callback") => "Возврат из соцсети",
        ("auth", "login", _) if method == "POST" => "Вход по паролю",
        ("auth", _, _) => "Вход и регистрация",
        ("api", _, _) => "API",
        ("admin", _, _) => "Администрирование",
        ("seller", _, _) => "Кабинет продавца",
        ("account", _, _) => "Кабинет покупателя",
        _ if docs => "Документация",
        ("module", _, _) => "Карточка модуля",
        ("catalog", _, _) => "Каталог",
        ("forum", _, _) => "Форум",
        ("blog" | "news", _, _) => "Публикации",
        ("", _, _) => "Главная",
        _ => "Другие страницы",
    }
}
pub fn important(status: i32, cause: &str) -> bool {
    status >= 500
        || matches!(
            cause,
            "release_missing" | "payments_unconfigured" | "provider_payload" | "oauth_exchange"
        )
}
fn default_reason(status: u16) -> &'static str {
    match status {
        0..400 => "ok",
        400 | 422 => "invalid",
        401 => "login",
        403 => "forbidden",
        404 => "missing",
        409 => "conflict",
        410 => "gone",
        425 => "early_data",
        429 => "limit",
        _ => "unknown",
    }
}
pub fn explanation(c: &str) -> (&'static str, &'static str) {
    match c {
        "database" => (
            "Ошибка операции PostgreSQL",
            "Проверьте доступность базы и изменения схемы.",
        ),
        "db_timeout" => (
            "Истекло время ожидания подключения к базе",
            "Проверьте пул соединений и нагрузку.",
        ),
        "template" => (
            "Ошибка формирования страницы",
            "Сверьте версию шаблонов с текущей сборкой.",
        ),
        "expired" => (
            "Ссылка для входа устарела или использована",
            "При росте доли проверьте срок действия и доставку писем.",
        ),
        "gone" => ("Ресурс удалён", "Проверьте старые ссылки на эту страницу."),
        "release_missing" => (
            "Файл релиза отсутствует в хранилище",
            "Сверьте установщик и метаданные опубликованного релиза.",
        ),
        "payments_unconfigured" => (
            "Платёжный способ недоступен",
            "Проверьте настройки терминала и продавца.",
        ),
        "provider_payload" => (
            "Некорректные данные уведомления",
            "Сверьте формат уведомлений с настройками платёжного провайдера.",
        ),
        "oauth_exchange" => (
            "Не удалось завершить обмен с сервисом входа",
            "Проверьте доступность провайдера и настройки приложения.",
        ),
        "missing" => (
            "Страница или ресурс не найдены",
            "Проверьте внутреннюю ссылку и историю переездов.",
        ),
        "forbidden" => (
            "Отказ в доступе",
            "Проверьте правила доступа для этой операции.",
        ),
        "login" => ("Требуется вход", "Проверьте переход к авторизации."),
        "invalid" => (
            "Запрос отклонён при проверке",
            "Проверьте форму и формат запроса.",
        ),
        "conflict" => (
            "Конфликт изменений",
            "Проверьте параллельное редактирование.",
        ),
        "early_data" => (
            "Запрос отправлен до завершения TLS-соединения",
            "Клиент может повторить запрос после установления соединения.",
        ),
        "limit" => ("Достигнут лимит запросов", "Посмотрите частоту повторов."),
        "upstream" => (
            "Прокси не получил рабочий ответ приложения",
            "Проверьте состояние процесса и связь с ним.",
        ),
        "upstream_timeout" => (
            "Прокси не дождался ответа",
            "Проверьте задержки приложения.",
        ),
        _ => (
            "Причина пока не определена",
            "Сопоставьте время и версию приложения с журналом службы.",
        ),
    }
}
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Event {
    pub id: Uuid,
    pub at: i64,
    pub site: String,
    pub operation: String,
    pub source: String,
    pub status: i32,
    pub cause: String,
    pub elapsed_ms: i64,
    pub page: String,
    pub referring_page: String,
    pub release: String,
}
#[derive(Hash, Eq, PartialEq, Clone, Serialize, Deserialize)]
pub struct Group {
    minute: i64,
    site: String,
    operation: String,
    source: String,
    status: i32,
    cause: String,
}
#[derive(Serialize, Deserialize)]
pub struct Counts {
    #[serde(flatten)]
    group: Group,
    total: i64,
    first_at: i64,
    last_at: i64,
}
#[derive(Serialize, Deserialize)]
pub struct Batch {
    id: Uuid,
    counts: Vec<Counts>,
    events: Vec<Event>,
    lost: u64,
}
static PUBLIC: LazyLock<RwLock<HashSet<(bool, String)>>> = LazyLock::new(Default::default);
static SENDER: OnceLock<mpsc::Sender<Event>> = OnceLock::new();
static LOST: AtomicU64 = AtomicU64::new(0);
static RELEASE: LazyLock<String> = LazyLock::new(|| {
    std::env::var("MONITOR_RELEASE")
        .unwrap_or_else(|_| concat!(env!("CARGO_PKG_VERSION"), "+", env!("MONITOR_BUILD")).into())
});
pub(crate) fn safe_page(docs: bool, p: &str) -> String {
    if p.len() > 300 {
        return String::new();
    }
    let mut clean = p;
    if let Some((lang, _rest)) = p.trim_start_matches('/').split_once('/')
        && crate::i18n::is_supported(lang)
    {
        clean = &p[lang.len() + 1..];
    }
    if matches!(
        clean,
        "/" | "/catalog" | "/blog" | "/news" | "/forum" | "/authors"
    ) || PUBLIC
        .read()
        .is_ok_and(|set| set.contains(&(docs, clean.to_owned())))
    {
        p.into()
    } else {
        String::new()
    }
}
pub async fn observe(State(s): State<AppState>, mut req: Request, next: Next) -> Response {
    let _traffic = s.priority.request();
    let id = if std::env::var("MONITOR_TRUST_PROXY_ID").as_deref() == Ok("1") {
        req.headers()
            .get("x-miro-request-id")
            .and_then(|v| v.to_str().ok()?.parse::<Uuid>().ok())
    } else {
        None
    }
    .unwrap_or_else(Uuid::new_v4);
    req.extensions_mut().insert(RequestId(id));
    let docs = req
        .headers()
        .get(header::HOST)
        .and_then(|v| v.to_str().ok()?.parse::<axum::http::uri::Authority>().ok())
        .is_some_and(|a| Some(a.host()) == s.config.docs_origin.host_str());
    let path = req.uri().path();
    let op = operation(path, req.method().as_str(), docs);
    let source = if op == "Проверка доступности" {
        "probe"
    } else if op == "API" || op == "Платёжное уведомление" {
        "api"
    } else if req.headers().contains_key("hx-request") {
        "htmx"
    } else if op == "Файлы витрины" {
        "asset"
    } else {
        "page"
    };
    let example = safe_page(docs, path);
    let referring = req
        .headers()
        .get(header::REFERER)
        .and_then(|h| url::Url::parse(h.to_str().ok()?).ok())
        .and_then(|url| {
            let d = url.origin() == s.config.docs_origin.origin();
            (d || url.origin() == s.config.primary_origin.origin())
                .then(|| safe_page(d, url.path()))
                .filter(|v| !v.is_empty())
                .map(|v| format!("{}{}", if d { "docs" } else { "market" }, v))
        })
        .unwrap_or_default();
    let start = Instant::now();
    let mut res = next.run(req).await;
    let status = res.status().as_u16();
    let cause = res
        .extensions()
        .get::<Cause>()
        .map_or(default_reason(status), |c| c.0);
    if status >= 500 {
        res.headers_mut()
            .insert("x-request-id", id.to_string().parse().expect("UUID"));
    }
    if let Some(q) = SENDER.get()
        && q.try_send(Event {
            id,
            at: now(),
            site: if docs { "docs" } else { "market" }.into(),
            operation: op.into(),
            source: source.into(),
            status: status.into(),
            cause: cause.into(),
            elapsed_ms: start.elapsed().as_millis() as i64,
            page: example,
            referring_page: referring,
            release: RELEASE.clone(),
        })
        .is_err()
    {
        LOST.fetch_add(1, Ordering::Relaxed);
    }
    res
}
pub async fn start(
    s: &AppState,
) -> anyhow::Result<(oneshot::Sender<()>, tokio::task::JoinHandle<()>)> {
    let dir = root().join("batches");
    let (tx, rx) = mpsc::channel(8192);
    SENDER
        .set(tx)
        .map_err(|_| anyhow::anyhow!("duplicate monitor"))?;
    let (stop, signal) = oneshot::channel();
    let writer = tokio::spawn(writer(dir, rx, signal));
    let pool = s.db.clone();
    tokio::spawn(async move {
        loop {
            if let Ok(rows)=sqlx::query_as::<_,(bool,String)>("SELECT on_docs,path FROM public_locale_sources WHERE position('#' in path)=0 ORDER BY on_docs,path LIMIT 50000").fetch_all(&pool).await && let Ok(mut set)=PUBLIC.write(){*set=rows.into_iter().collect();}
            tokio::time::sleep(Duration::from_secs(60)).await;
        }
    });
    Ok((stop, writer))
}
async fn writer(dir: PathBuf, mut rx: mpsc::Receiver<Event>, mut stop: oneshot::Receiver<()>) {
    let mut tick = tokio::time::interval(Duration::from_secs(3));
    let mut stopping = false;
    let mut groups = HashMap::<Group, Counts>::new();
    let mut events = Vec::new();
    loop {
        let mut finished = false;
        tokio::select! {
            _=&mut stop, if !stopping => { rx.close(); stopping = true; continue; }
            e=rx.recv()=>{if let Some(e)=e {
                let key=Group{minute:e.at/60*60,site:e.site.clone(),operation:e.operation.clone(),source:e.source.clone(),status:e.status,cause:e.cause.clone()};
                let c=groups.entry(key.clone()).or_insert_with(||Counts{group:key,total:0,first_at:e.at,last_at:e.at});
                c.total+=1;c.last_at=e.at;
                let urgent = important(e.status,&e.cause);
                if urgent||e.status>=400 && c.total<=3{events.push(e);}
                if events.len()<1024 && (!urgent || !rx.is_empty()) {continue;}
                } else {finished = true;}
            }
            _=tick.tick()=>{}
        }
        let lost = LOST.swap(0, Ordering::Relaxed);
        if groups.is_empty() && lost == 0 {
            if finished {
                break;
            }
            continue;
        }
        let batch = Batch {
            id: Uuid::now_v7(),
            counts: groups.drain().map(|(_, v)| v).collect(),
            events: std::mem::take(&mut events),
            lost,
        };
        let result = async {
            fs::create_dir_all(&dir).await?;
            let mut used = 0;
            let mut files = fs::read_dir(&dir).await?;
            while let Some(f) = files.next_entry().await? {
                if let Ok(m) = f.metadata().await {
                    used += m.len();
                }
            }
            if used >= 64 * 1024 * 1024 {
                return Err(std::io::Error::other("buffer full"));
            }
            atomic(
                &dir.join(format!("{}.json", batch.id)),
                &serde_json::to_vec(&batch)?,
            )
            .await
        }
        .await;
        if result.is_err() {
            if lost == 0 {
                tracing::warn!("Не удалось сохранить пакет HTTP-мониторинга");
            }
            LOST.fetch_add(
                lost + batch.counts.iter().map(|c| c.total as u64).sum::<u64>(),
                Ordering::Relaxed,
            );
        }
        if finished {
            break;
        }
    }
}
