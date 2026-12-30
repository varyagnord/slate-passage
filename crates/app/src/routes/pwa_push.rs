//! PWA Manifest, Service Worker (`/sw.js`), Offline Fallback, Web Push API (`/api/v1/push/*`),
//! Unified User Notification Inbox (`/account/notifications`, `/api/v1/notifications/*`),
//! and Sitewide Announcements + Admin Levers (`/admin/announcements`).

use axum::{
    Form, Json,
    extract::{Extension, Path, Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Redirect, Response},
};
use miropencart_templates::{
    asset_url,
    pwa_push::{
        AdminAnnouncementRow, AdminAnnouncementsTemplate, AdminPushStats, BellPanelTemplate,
        CustomerNotificationsTemplate, NotifyInboxItemRow, NotifyPrefsView, OfflineTemplate,
        PushDeviceRow,
    },
};
use serde::Deserialize;
use uuid::Uuid;

use super::{
    admin_access::OWNER,
    auth::{AdminSession, require_same_origin},
    customer,
};
use crate::{
    error::{AppError, HtmlTemplate},
    i18n::ActiveLang,
    services::{
        dm_bridge,
        notifications_hub::{self, NotifyCategory},
        web_push,
    },
    state::AppState,
};

fn no_store_headers() -> [(header::HeaderName, &'static str); 2] {
    [
        (header::CACHE_CONTROL, "no-store, no-cache, must-revalidate"),
        (header::VARY, "Cookie"),
    ]
}

fn category_label_ru(cat: &str) -> &'static str {
    match cat {
        "orders_billing" => "Заказы и подписки",
        "module_updates" => "Обновления модулей",
        "messages" => "Сообщения",
        "announcements" => "Новости площадки",
        "sales" => "Продажи и выплаты",
        _ => "Система",
    }
}

fn safe_cta_href(raw: &str) -> Result<String, AppError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    if (trimmed.starts_with('/') && !trimmed.starts_with("//")) || trimmed.starts_with("https://") {
        Ok(trimmed.chars().take(256).collect())
    } else {
        Err(AppError::BadRequest(
            "Ссылка должна начинаться с / или https://".into(),
        ))
    }
}

fn detect_platform(user_agent: &str, client_hint: Option<&str>) -> &'static str {
    if client_hint == Some("ios_pwa") {
        return "ios_pwa";
    }
    let ua = user_agent.to_ascii_lowercase();
    if ua.contains("iphone") || ua.contains("ipad") || ua.contains("ipod") {
        return "ios_pwa";
    }
    if client_hint == Some("android") || ua.contains("android") {
        return "android";
    }
    "desktop"
}

fn derive_device_label(user_agent: &str, platform: &str) -> String {
    let ua = user_agent.to_ascii_lowercase();
    let browser = if ua.contains("yabrowser") || ua.contains("yowser") {
        "Яндекс Браузер"
    } else if ua.contains("edg/") {
        "Microsoft Edge"
    } else if ua.contains("firefox/") {
        "Firefox"
    } else if ua.contains("safari/") && !ua.contains("chrome/") && !ua.contains("crios/") {
        "Safari"
    } else if ua.contains("chrome/") || ua.contains("crios/") {
        "Chrome"
    } else {
        "Браузер"
    };
    let os = match platform {
        "ios_pwa" => "iOS PWA",
        "android" => "Android",
        _ if ua.contains("windows") => "Windows",
        _ if ua.contains("mac os x") || ua.contains("macintosh") => "macOS",
        _ if ua.contains("linux") => "Linux",
        _ => "Desktop",
    };
    format!("{browser} · {os}")
}

fn url_encode_query(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 16);
    for byte in s.as_bytes() {
        if matches!(
            *byte,
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~'
        ) {
            out.push(*byte as char);
        } else if *byte == b' ' {
            out.push('+');
        } else {
            out.push('%');
            out.push_str(&format!("{byte:02X}"));
        }
    }
    out
}

fn sanitize_slug(raw: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in raw.trim().to_ascii_lowercase().chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch);
            prev_dash = false;
        } else if (ch == '-' || ch == '_' || ch == ' ') && !out.is_empty() && !prev_dash {
            out.push('-');
            prev_dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    if out.len() > 64 {
        out.truncate(64);
    }
    out
}

async fn bump_layout_everywhere(state: &AppState) {
    state.presentation.layout.invalidate();
    state.cache.bump_layout();
    let _ = sqlx::query("SELECT pg_notify('miro_cache_epochs', 'layout')")
        .execute(&state.db)
        .await;
}

/// `GET /manifest.webmanifest`
pub async fn manifest_webmanifest() -> Response {
    let icon_192 = asset_url("/static/pwa-192.avif");
    let icon_512 = asset_url("/static/pwa-512.avif");
    let icon_maskable = asset_url("/static/pwa-maskable-512.avif");

    let doc = serde_json::json!({
        "id": "/",
        "name": "Мир OpenCart — Маркетплейс модулей",
        "short_name": "Мир OC",
        "description": "Каталог модулей, лицензии, подписки, документация и техподдержка для OpenCart и ocStore.",
        "lang": "ru",
        "dir": "ltr",
        "start_url": "/?source=pwa",
        "scope": "/",
        "display": "standalone",
        "display_override": ["window-controls-overlay", "standalone"],
        "orientation": "any",
        "theme_color": "#1D4ED8",
        "background_color": "#FFFFFF",
        "categories": ["business", "developer", "shopping"],
        "icons": [
            { "src": icon_192, "sizes": "192x192", "type": "image/avif", "purpose": "any" },
            { "src": icon_512, "sizes": "512x512", "type": "image/avif", "purpose": "any" },
            { "src": icon_maskable, "sizes": "512x512", "type": "image/avif", "purpose": "maskable" }
        ],
        "shortcuts": [
            {
                "name": "Каталог модулей",
                "short_name": "Каталог",
                "url": "/catalog?source=pwa-shortcut",
                "icons": [{ "src": icon_192, "sizes": "192x192", "type": "image/avif" }]
            },
            {
                "name": "Личный кабинет",
                "short_name": "Кабинет",
                "url": "/account?source=pwa-shortcut",
                "icons": [{ "src": icon_192, "sizes": "192x192", "type": "image/avif" }]
            },
            {
                "name": "Уведомления",
                "short_name": "Уведомления",
                "url": "/account/notifications?source=pwa-shortcut",
                "icons": [{ "src": icon_192, "sizes": "192x192", "type": "image/avif" }]
            }
        ]
    });

    let body = serde_json::to_vec(&doc).unwrap_or_else(|_| b"{}".to_vec());
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "application/manifest+json; charset=utf-8"),
            (header::CACHE_CONTROL, "public, max-age=3600"),
        ],
        body,
    )
        .into_response()
}

/// `GET /sw.js` — Progressive Web App Service Worker with strict private bypasses + RFC 8291 push handling.
pub async fn service_worker_js() -> Response {
    let icon_192 = asset_url("/static/pwa-192.avif");
    let css_url = asset_url("/static/css/app.generated.css");
    let js_script = format!(
        r#"/* Мир OpenCart Service Worker (v33) */
'use strict';

const STATIC_CACHE = 'miroc-static-v33';
const MEDIA_CACHE = 'miroc-media-v33';
const OFFLINE_URL = '/offline';
const DEFAULT_ICON = {icon_json};
const PRECACHE_URLS = [OFFLINE_URL, DEFAULT_ICON, {css_json}];
const MAX_STATIC_ENTRIES = 160;
const MAX_MEDIA_ENTRIES = 120;

const BYPASS_PREFIXES = [
  '/admin',
  '/seller',
  '/account',
  '/checkout',
  '/auth',
  '/api/',
  '/ws/',
  '/webhooks/',
  '/downloads/',
  '/subscriptions/',
  '/cart',
  '/messages',
  '/exchange/deals',
  '/profile/'
];

function isBypassPath(pathname) {{
  for (let i = 0; i < BYPASS_PREFIXES.length; i++) {{
    if (pathname.startsWith(BYPASS_PREFIXES[i])) return true;
  }}
  if (/^\/module\/[^/]+\/download\//.test(pathname)) return true;
  return false;
}}

async function trimCache(cacheName, maxItems) {{
  const cache = await caches.open(cacheName);
  const keys = await cache.keys();
  if (keys.length <= maxItems) return;
  const toDelete = keys.slice(0, keys.length - maxItems);
  await Promise.all(toDelete.map((req) => cache.delete(req)));
}}

self.addEventListener('install', (event) => {{
  event.waitUntil(
    caches.open(STATIC_CACHE)
      .then((cache) => Promise.allSettled(PRECACHE_URLS.map((u) => cache.add(u))))
      .then(() => self.skipWaiting())
  );
}});

self.addEventListener('activate', (event) => {{
  const keep = new Set([STATIC_CACHE, MEDIA_CACHE]);
  event.waitUntil(
    caches.keys()
      .then((keys) => Promise.all(keys.filter((k) => /^miroc-(static|media|doc)-v[0-9]+$/.test(k) && !keep.has(k)).map((k) => caches.delete(k))))
      .then(() => self.clients.claim())
  );
}});

self.addEventListener('fetch', (event) => {{
  const req = event.request;
  if (req.method !== 'GET') return;

  let url;
  try {{
    url = new URL(req.url);
  }} catch (_) {{
    return;
  }}
  if (url.origin !== self.location.origin) return;
  if (isBypassPath(url.pathname.replace(/^\/[a-z][a-z](?=\/)/i, '')) || url.pathname === '/sw.js') return;

  // Mutable URLs use the HTTP cache and its validators. Never serve stale media
  // on a normal visit, after a 404, or when an origin requires revalidation.
  const staticFile = url.pathname.startsWith('/static/');
  const image = /^\/(?:media\/images|img|photos)\//.test(url.pathname);
  if (staticFile || image) {{
    if (req.headers.has('range') || req.headers.has('authorization') ||
        req.cache === 'no-store' || /\.(?:png|jpe?g|gif|webp)$/i.test(url.pathname)) return;
    const versioned = /^\/static\/v\/[a-f0-9]{{24}}\//.test(url.pathname) ||
      (image && /^\?v=[a-f0-9]{{24}}$/.test(url.search));
    const name = staticFile ? STATIC_CACHE : MEDIA_CACHE;
    const limit = staticFile ? MAX_STATIC_ENTRIES : MAX_MEDIA_ENTRIES;
    const task = (async () => {{
      const cache = await caches.open(name).catch(() => null);
      const old = cache && await cache.match(req).catch(() => null);
      if (versioned && old && req.cache === 'default' &&
          /immutable/i.test(old.headers.get('cache-control') || '')) return old;
      let res;
      try {{
        res = await fetch(req);
      }} catch (error) {{
        if (old && !/must-revalidate|no-cache|no-store|private/i.test(old.headers.get('cache-control') || '')) return old;
        throw error;
      }}
      const cc = res.headers.get('cache-control') || '';
      if (cache && res.status === 200 && res.type === 'basic' && !res.redirected &&
          /public/i.test(cc) && !/no-store|private|no-cache|must-revalidate/i.test(cc) &&
          !/cookie|authorization|\*/i.test(res.headers.get('vary') || '') && versioned &&
          /immutable/i.test(cc)) {{
        const copy = res.clone();
        event.waitUntil(cache.put(req, copy).then(() => trimCache(name, limit)).catch(() => {{}}));
      }} else if (cache && old && (res.ok || res.status === 404 || res.status === 410)) {{
        event.waitUntil(cache.delete(req).catch(() => {{}}));
      }}
      return res;
    }})();
    event.respondWith(task);
    return;
  }}

  if (req.mode === 'navigate') {{
    event.respondWith((async () => {{
      try {{
        const res = await fetch(req);
        if (res && res.status >= 502 && res.status <= 504) {{
          return (await caches.match(OFFLINE_URL)) || res;
        }}
        return res;
      }} catch (_) {{
        return (await caches.match(OFFLINE_URL)) || Response.error();
      }}
    }})());
  }}
}});

self.addEventListener('message', (event) => {{
  if (event.data && event.data.type === 'CLEAR_DOC_CACHE') {{
    event.waitUntil(caches.delete('miroc-doc-v32'));
  }}
}});

self.addEventListener('push', (event) => {{
  let data = {{ title: 'Мир OpenCart', body: '', url: '/account/notifications', tag: 'miroc-push', badge_count: null }};
  if (event.data) {{
    try {{
      const parsed = event.data.json();
      if (parsed && typeof parsed === 'object') {{
        data = Object.assign(data, parsed);
      }}
    }} catch (_) {{
      data.body = event.data.text() || '';
    }}
  }}

  const options = {{
    body: data.body || '',
    icon: DEFAULT_ICON,
    badge: DEFAULT_ICON,
    tag: data.tag || 'miroc-push',
    renotify: true,
    data: {{ url: data.url || '/account/notifications' }}
  }};

  event.waitUntil((async () => {{
    if (typeof navigator !== 'undefined' && navigator.setAppBadge && typeof data.badge_count === 'number') {{
      try {{
        if (data.badge_count > 0) await navigator.setAppBadge(data.badge_count);
        else await navigator.clearAppBadge();
      }} catch (_) {{}}
    }}
    await self.registration.showNotification(data.title || 'Мир OpenCart', options);
    try {{
      const winClients = await self.clients.matchAll({{ type: 'window', includeUncontrolled: true }});
      for (const client of winClients) {{
        client.postMessage({{
          type: 'PUSH_RECEIVED',
          badge_count: typeof data.badge_count === 'number' ? data.badge_count : null,
          url: data.url || '/account/notifications'
        }});
      }}
    }} catch (_) {{}}
  }})());
}});

self.addEventListener('notificationclick', (event) => {{
  event.notification.close();
  const rawUrl = (event.notification.data && event.notification.data.url) || '/account/notifications';
  let targetUrl;
  try {{
    const u = new URL(rawUrl, self.location.origin);
    targetUrl = u.origin === self.location.origin ? u.href : (self.location.origin + '/account/notifications');
  }} catch (_) {{
    targetUrl = self.location.origin + '/account/notifications';
  }}

  event.waitUntil((async () => {{
    const winClients = await self.clients.matchAll({{ type: 'window', includeUncontrolled: true }});
    for (const client of winClients) {{
      if (client.url.startsWith(self.location.origin) && 'focus' in client) {{
        await client.focus();
        if ('navigate' in client) {{
          try {{ await client.navigate(targetUrl); }} catch (_) {{}}
        }}
        return;
      }}
    }}
    if (self.clients.openWindow) {{
      await self.clients.openWindow(targetUrl);
    }}
  }})());
}});

self.addEventListener('pushsubscriptionchange', (event) => {{
  event.waitUntil((async () => {{
    try {{
      const res = await fetch('/api/v1/push/vapid-key', {{ credentials: 'same-origin' }});
      if (!res.ok) return;
      const cfg = await res.json();
      if (!cfg.ready || !cfg.public_key) return;
      const pad = '='.repeat((4 - cfg.public_key.length % 4) % 4);
      const raw = atob((cfg.public_key + pad).replace(/-/g, '+').replace(/_/g, '/'));
      const keyBytes = Uint8Array.from(raw, (c) => c.charCodeAt(0));
      const newSub = await self.registration.pushManager.subscribe({{
        userVisibleOnly: true,
        applicationServerKey: keyBytes
      }});
      const json = newSub.toJSON();
      await fetch('/api/v1/push/subscribe', {{
        method: 'POST',
        credentials: 'same-origin',
        headers: {{ 'Content-Type': 'application/json' }},
        body: JSON.stringify({{ endpoint: json.endpoint, keys: json.keys }})
      }});
    }} catch (_) {{}}
  }})());
}});
"#,
        icon_json = serde_json::to_string(icon_192).unwrap_or_else(|_| "\"/static/pwa-192.avif\"".into()),
        css_json = serde_json::to_string(css_url).unwrap_or_else(|_| "\"/static/css/app.generated.css\"".into()),
    );

    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "application/javascript; charset=utf-8"),
            (header::CACHE_CONTROL, "no-cache, no-store, must-revalidate"),
            (
                header::HeaderName::from_static("service-worker-allowed"),
                "/",
            ),
        ],
        js_script,
    )
        .into_response()
}

/// `GET /offline`
pub async fn offline_page(Extension(ActiveLang(lang)): Extension<ActiveLang>) -> Response {
    (
        StatusCode::OK,
        [(header::CACHE_CONTROL, "public, max-age=300")],
        HtmlTemplate(OfflineTemplate { lang }),
    )
        .into_response()
}

/// `GET /api/v1/push/vapid-key`
pub async fn get_vapid_key(State(state): State<AppState>) -> Response {
    let cfg = web_push::load_runtime_config(&state.db).await;
    let body = serde_json::json!({
        "enabled": cfg.web_push_enabled,
        "ready": cfg.ready(),
        "public_key": if cfg.ready() { cfg.vapid_public_key.as_str() } else { "" },
        "pwa_install_prompt": cfg.pwa_install_prompt,
    });
    (StatusCode::OK, no_store_headers(), Json(body)).into_response()
}

#[derive(Deserialize)]
pub struct PushKeysInput {
    pub p256dh: String,
    pub auth: String,
}

#[derive(Deserialize)]
pub struct SubscribePushInput {
    pub endpoint: String,
    pub keys: PushKeysInput,
    #[serde(default)]
    pub platform: Option<String>,
    #[serde(default)]
    pub timezone_offset_min: Option<i16>,
}

/// `POST /api/v1/push/subscribe`
async fn push_recipient(state:&AppState,headers:&HeaderMap)->Result<Uuid,AppError>{
    if headers.contains_key("x-miro-owner-push"){
        return super::auth::admin_session(state,headers).await?.filter(|s|s.user_id==OWNER && s.fresh)
            .map(|s|s.user_id).ok_or(AppError::Forbidden)
    }
    customer::current(state,headers).await?.map(|u|u.id).ok_or(AppError::Unauthorized)
}

pub async fn subscribe_push(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(input): Json<SubscribePushInput>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let recipient=push_recipient(&state,&headers).await?;

    let cfg = web_push::load_runtime_config(&state.db).await;
    if !cfg.ready() {
        return Err(AppError::BadRequest(
            "Web Push временно отключён или не настроены VAPID-ключи.".into(),
        ));
    }

    web_push::validate_and_client_for(&input.endpoint)
        .await
        .map_err(|err| AppError::BadRequest(format!("Некорректный Push endpoint: {err}")))?;
    web_push::validate_subscription_keys(&input.keys.p256dh, &input.keys.auth)
        .map_err(|err| AppError::BadRequest(format!("Некорректные ключи шифрования браузера: {err}")))?;

    let ua = headers
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .chars()
        .take(280)
        .collect::<String>();
    let platform = detect_platform(&ua, input.platform.as_deref());
    let device_label = derive_device_label(&ua, platform);
    let sub_id = Uuid::now_v7();

    let saved_id: Uuid = sqlx::query_scalar(
        "INSERT INTO web_push_subscriptions
            (id, user_id, endpoint, p256dh, auth_secret, platform, device_label, user_agent)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
         ON CONFLICT (endpoint) DO UPDATE
           SET user_id = excluded.user_id,
               p256dh = excluded.p256dh,
               auth_secret = excluded.auth_secret,
               platform = excluded.platform,
               device_label = excluded.device_label,
               user_agent = excluded.user_agent,
               fail_count = 0,
               last_error = '',
               revoked_at = NULL,
               updated_at = now()
          WHERE web_push_subscriptions.user_id=excluded.user_id OR web_push_subscriptions.revoked_at IS NOT NULL
         RETURNING id",
    )
    .bind(sub_id)
    .bind(recipient)
    .bind(input.endpoint.trim())
    .bind(input.keys.p256dh.trim())
    .bind(input.keys.auth.trim())
    .bind(platform)
    .bind(&device_label)
    .bind(&ua)
    .fetch_optional(&state.db)
    .await?.ok_or_else(||AppError::BadRequest("Браузер уже связан с другим аккаунтом. Отключите прежнюю подписку в нём или используйте отдельный профиль.".into()))?;

    if let Some(tz) = input.timezone_offset_min {
        let clamped_tz = tz.clamp(-720, 840);
        let _ = sqlx::query(
            "INSERT INTO user_notification_prefs (user_id, timezone_offset_min)
             VALUES ($1, $2)
             ON CONFLICT (user_id) DO UPDATE
               SET timezone_offset_min = excluded.timezone_offset_min,
                   updated_at = now()",
        )
        .bind(recipient)
        .bind(clamped_tz)
        .execute(&state.db)
        .await;
    }

    Ok((
        StatusCode::OK,
        no_store_headers(),
        Json(serde_json::json!({
            "ok": true,
            "id": saved_id,
            "platform": platform,
            "device_label": device_label,
        })),
    )
        .into_response())
}

#[derive(Deserialize)]
pub struct UnsubscribePushInput {
    pub endpoint: String,
}

/// `POST /api/v1/push/unsubscribe`
pub async fn unsubscribe_push(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(input): Json<UnsubscribePushInput>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let recipient=push_recipient(&state,&headers).await?;

    sqlx::query(
        "UPDATE web_push_subscriptions
         SET revoked_at = now(), updated_at = now()
         WHERE user_id = $1 AND endpoint = $2 AND revoked_at IS NULL",
    )
    .bind(recipient)
    .bind(input.endpoint.trim())
    .execute(&state.db)
    .await?;

    Ok((
        StatusCode::OK,
        no_store_headers(),
        Json(serde_json::json!({ "ok": true })),
    )
        .into_response())
}

/// `POST /api/v1/push/test`
pub async fn test_push(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let recipient=push_recipient(&state,&headers).await?;

    let cfg = web_push::load_runtime_config(&state.db).await;
    if !cfg.ready() {
        return Ok((
            StatusCode::BAD_REQUEST,
            no_store_headers(),
            Json(serde_json::json!({
                "ok": false,
                "error": "Web Push отключён или не настроены VAPID-ключи."
            })),
        )
            .into_response());
    }

    let active_devices: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM web_push_subscriptions WHERE user_id = $1 AND revoked_at IS NULL",
    )
    .bind(recipient)
    .fetch_one(&state.db)
    .await?;

    if active_devices == 0 {
        return Ok((
            StatusCode::BAD_REQUEST,
            no_store_headers(),
            Json(serde_json::json!({
                "ok": false,
                "error": "Нет активной подписки в этом браузере. Нажмите «Включить Web Push»."
            })),
        )
            .into_response());
    }

    notifications_hub::dispatch_user(
        &state,
        recipient,
        NotifyCategory::System,
        "success",
        "Тестовый Push — Мир OpenCart",
        "Уведомления на этом устройстве работают исправно.",
        if recipient==OWNER{"/admin/announcements#pwa-push"}else{"/account/notifications"},
        None,
        "high",
        "test-push",
    )
    .await;

    Ok((
        StatusCode::OK,
        no_store_headers(),
        Json(serde_json::json!({
            "ok": true,
            "active_devices": active_devices
        })),
    )
        .into_response())
}

async fn render_bell_panel_for_user(state: &AppState, user_id: Uuid) -> Result<Response, AppError> {
    let items_fut = sqlx::query_as::<_, (Uuid, String, String, String, String, String, String, bool)>(
        "SELECT id, category, severity, title, body, href,
                to_char(created_at AT TIME ZONE 'Europe/Moscow', 'DD.MM HH24:MI'),
                read_at IS NULL
         FROM user_notifications
         WHERE user_id = $1 AND dismissed_at IS NULL
         ORDER BY created_at DESC, id DESC
         LIMIT 15",
    )
    .bind(user_id)
    .fetch_all(&state.db);

    let unread_fut = sqlx::query_scalar::<_, i64>(
        "SELECT count(*) FROM user_notifications
         WHERE user_id = $1 AND read_at IS NULL AND dismissed_at IS NULL",
    )
    .bind(user_id)
    .fetch_one(&state.db);

    let push_fut = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS (SELECT 1 FROM web_push_subscriptions WHERE user_id = $1 AND revoked_at IS NULL)",
    )
    .bind(user_id)
    .fetch_one(&state.db);

    let cfg_fut = web_push::load_runtime_config(&state.db);

    let (rows_res, unread_res, push_res, cfg) =
        tokio::join!(items_fut, unread_fut, push_fut, cfg_fut);

    let items = rows_res?
        .into_iter()
        .map(
            |(id, category, severity, title, body, href, created_at, is_unread)| NotifyInboxItemRow {
                id: id.to_string(),
                category_label: category_label_ru(&category).to_owned(),
                severity,
                title,
                body,
                href,
                created_at,
                is_unread,
            },
        )
        .collect();

    Ok((
        StatusCode::OK,
        no_store_headers(),
        HtmlTemplate(BellPanelTemplate {
            items,
            unread_count: unread_res.unwrap_or(0),
            has_push_device: push_res.unwrap_or(false),
            push_enabled_globally: cfg.ready(),
        }),
    )
        .into_response())
}

/// `GET /api/v1/notifications/panel`
pub async fn bell_panel(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    let Some(user) = customer::current(&state, &headers).await? else {
        return Ok((
            StatusCode::UNAUTHORIZED,
            no_store_headers(),
            "Войдите в аккаунт для просмотра уведомлений.",
        )
            .into_response());
    };
    render_bell_panel_for_user(&state, user.id).await
}

fn escape_html_text(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 8);
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

fn is_notif_item_target(hx_target: &str) -> bool {
    let norm = hx_target.trim();
    norm.starts_with("notif-item-")
        || norm.starts_with("#notif-item-")
        || norm.contains("#notif-item-")
}

fn oob_unread_badges_html(unread_count: i64) -> String {
    let hidden_attr = if unread_count <= 0 { " hidden" } else { "" };
    let label = if unread_count > 99 {
        "99+".to_owned()
    } else {
        unread_count.max(0).to_string()
    };
    format!(
        r##"<hx-partial hx-target="#bell-unread-badge" hx-swap="outerMorph"><span id="bell-unread-badge" data-live-counter="inbox" class="live-counter-badge"{hidden_attr}>{label}</span></hx-partial><hx-partial hx-target="#notif-history-unread" hx-swap="textContent">{unread_count}</hx-partial>"##
    )
}

/// `POST /api/v1/notifications/{id}/read`
pub async fn mark_one_read(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let user = customer::current(&state, &headers)
        .await?
        .ok_or(AppError::Unauthorized)?;

    sqlx::query(
        "UPDATE user_notifications
         SET read_at = COALESCE(read_at, now())
         WHERE id = $1 AND user_id = $2",
    )
    .bind(id)
    .bind(user.id)
    .execute(&state.db)
    .await?;

    dm_bridge::push_user_unread_counters(&state, user.id).await;

    let is_htmx = headers.get("hx-request").and_then(|v| v.to_str().ok()) == Some("true");
    if is_htmx {
        let hx_target = headers
            .get("hx-target")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        if is_notif_item_target(hx_target) {
            let row: Option<(Uuid, String, String, String, String, String, bool)> = sqlx::query_as(
                "SELECT id, category, title, body, href,
                        to_char(created_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY HH24:MI'),
                        read_at IS NULL
                 FROM user_notifications
                 WHERE id = $1 AND user_id = $2 AND dismissed_at IS NULL",
            )
            .bind(id)
            .bind(user.id)
            .fetch_optional(&state.db)
            .await?;

            let unread_count: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM user_notifications
                 WHERE user_id = $1 AND read_at IS NULL AND dismissed_at IS NULL",
            )
            .bind(user.id)
            .fetch_one(&state.db)
            .await
            .unwrap_or(0);

            let mut html = String::new();
            if let Some((nid, cat, title, body, href, created_at, is_unread)) = row {
                let row_cls = if is_unread {
                    "py-3 flex flex-wrap items-start justify-between gap-3 bg-blue-50/30 -mx-3 px-3 rounded-lg"
                } else {
                    "py-3 flex flex-wrap items-start justify-between gap-3"
                };
                let cat_esc = escape_html_text(category_label_ru(&cat));
                let title_esc = escape_html_text(&title);
                let body_esc = escape_html_text(&body);
                let title_html = if href.is_empty() {
                    format!(r#"<strong class="block text-sm text-(--ink)">{title_esc}</strong>"#)
                } else {
                    let href_esc = escape_html_text(&href);
                    format!(r#"<a href="{href_esc}" class="block text-sm font-bold text-(--ink) hover:text-(--accent)">{title_esc}</a>"#)
                };
                let body_html = if body_esc.is_empty() {
                    String::new()
                } else {
                    format!(r#"<p class="text-sm text-(--muted)">{body_esc}</p>"#)
                };
                html.push_str(&format!(
                    r##"<li id="notif-item-{nid}" class="{row_cls}">
                       <div class="min-w-0 flex-1 space-y-0.5">
                         <div class="flex items-center gap-2 text-xs text-(--muted)">
                           <span class="font-semibold">{cat_esc}</span>
                           <span>·</span>
                           <time>{created_at}</time>
                         </div>
                         {title_html}
                         {body_html}
                       </div>
                       <div class="flex items-center gap-1.5 shrink-0">
                         <button type="button" hx-post="/api/v1/notifications/{nid}/dismiss" hx-target="#notif-item-{nid}" hx-swap="outerHTML" aria-label="Скрыть уведомление" class="rounded-lg border border-(--border) px-2 py-1 text-xs text-(--muted) hover:bg-slate-50 hover:text-(--ink)">×</button>
                       </div>
                     </li>"##
                ));
            }
            html.push_str(&oob_unread_badges_html(unread_count));
            return Ok((
                StatusCode::OK,
                no_store_headers(),
                [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
                html,
            )
                .into_response());
        }
        return render_bell_panel_for_user(&state, user.id).await;
    }
    Ok(Redirect::to("/account/notifications").into_response())
}

/// `POST /api/v1/notifications/{id}/dismiss`
pub async fn dismiss_one_notification(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let user = customer::current(&state, &headers)
        .await?
        .ok_or(AppError::Unauthorized)?;

    sqlx::query(
        "UPDATE user_notifications
         SET dismissed_at = COALESCE(dismissed_at, now()),
             read_at = COALESCE(read_at, now())
         WHERE id = $1 AND user_id = $2",
    )
    .bind(id)
    .bind(user.id)
    .execute(&state.db)
    .await?;

    dm_bridge::push_user_unread_counters(&state, user.id).await;

    if headers.get("hx-request").and_then(|v| v.to_str().ok()) == Some("true") {
        let hx_target = headers
            .get("hx-target")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        if is_notif_item_target(hx_target) {
            let unread_count: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM user_notifications
                 WHERE user_id = $1 AND read_at IS NULL AND dismissed_at IS NULL",
            )
            .bind(user.id)
            .fetch_one(&state.db)
            .await
            .unwrap_or(0);
            return Ok((
                StatusCode::OK,
                no_store_headers(),
                [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
                oob_unread_badges_html(unread_count),
            )
                .into_response());
        }
        return render_bell_panel_for_user(&state, user.id).await;
    }
    Ok(Redirect::to("/account/notifications").into_response())
}

/// `POST /api/v1/notifications/read-all` or `POST /account/notifications/read-all`
pub async fn mark_all_read(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let user = customer::current(&state, &headers)
        .await?
        .ok_or(AppError::Unauthorized)?;

    sqlx::query(
        "UPDATE user_notifications
         SET read_at = now()
         WHERE user_id = $1 AND read_at IS NULL AND dismissed_at IS NULL",
    )
    .bind(user.id)
    .execute(&state.db)
    .await?;

    dm_bridge::push_user_unread_counters(&state, user.id).await;

    if headers.get("hx-request").and_then(|v| v.to_str().ok()) == Some("true") {
        return render_bell_panel_for_user(&state, user.id).await;
    }
    Ok(Redirect::to("/account/notifications?notice=read_all").into_response())
}

/// `POST /api/v1/announcements/{id}/dismiss`
pub async fn dismiss_announcement(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let _ = sqlx::query(
        "UPDATE site_announcements SET dismissals_count = dismissals_count + 1 WHERE id = $1",
    )
    .bind(id)
    .execute(&state.db)
    .await;
    Ok(StatusCode::NO_CONTENT.into_response())
}

/// `POST /api/v1/announcements/{id}/click`
pub async fn click_announcement(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let _ = sqlx::query(
        "UPDATE site_announcements SET clicks_count = clicks_count + 1 WHERE id = $1",
    )
    .bind(id)
    .execute(&state.db)
    .await;
    Ok(StatusCode::NO_CONTENT.into_response())
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct NoticeQuery {
    pub notice: String,
    pub error: String,
}

/// `GET /account/notifications`
pub async fn account_notifications(
    State(state): State<AppState>,
    headers: HeaderMap,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Query(query): Query<NoticeQuery>,
) -> Result<Response, AppError> {
    let Some(user) = customer::current(&state, &headers).await? else {
        return Ok(Redirect::to("/auth/login?next=/account/notifications").into_response());
    };

    let cfg_fut = web_push::load_runtime_config(&state.db);
    let prefs_fut = sqlx::query_as::<_, (bool, bool, bool, bool, bool, bool, i16, i16, i16)>(
        "SELECT notify_orders_billing, notify_module_updates, notify_messages,
                notify_announcements, notify_sales, quiet_hours_enabled,
                quiet_start_hour, quiet_end_hour, timezone_offset_min
         FROM user_notification_prefs WHERE user_id = $1",
    )
    .bind(user.id)
    .fetch_optional(&state.db);

    let devices_fut = sqlx::query_as::<_, (Uuid, String, String, Option<String>, String, i32)>(
        "SELECT id, platform, device_label,
                to_char(last_success_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY HH24:MI'),
                to_char(created_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY HH24:MI'),
                fail_count
         FROM web_push_subscriptions
         WHERE user_id = $1 AND revoked_at IS NULL
         ORDER BY updated_at DESC",
    )
    .bind(user.id)
    .fetch_all(&state.db);

    let items_fut = sqlx::query_as::<_, (Uuid, String, String, String, String, String, String, bool)>(
        "SELECT id, category, severity, title, body, href,
                to_char(created_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY HH24:MI'),
                read_at IS NULL
         FROM user_notifications
         WHERE user_id = $1 AND dismissed_at IS NULL
         ORDER BY created_at DESC, id DESC
         LIMIT 50",
    )
    .bind(user.id)
    .fetch_all(&state.db);

    let unread_fut = sqlx::query_scalar::<_, i64>(
        "SELECT count(*) FROM user_notifications
         WHERE user_id = $1 AND read_at IS NULL AND dismissed_at IS NULL",
    )
    .bind(user.id)
    .fetch_one(&state.db);

    let (cfg, prefs_res, devices_res, items_res, unread_res) =
        tokio::join!(cfg_fut, prefs_fut, devices_fut, items_fut, unread_fut);

    let prefs = match prefs_res? {
        Some((ord, upd, msg, ann, sal, q_on, q_st, q_end, tz)) => NotifyPrefsView {
            notify_orders_billing: ord,
            notify_module_updates: upd,
            notify_messages: msg,
            notify_announcements: ann,
            notify_sales: sal,
            quiet_hours_enabled: q_on,
            quiet_start_hour: q_st,
            quiet_end_hour: q_end,
            timezone_offset_min: tz,
        },
        None => NotifyPrefsView {
            notify_orders_billing: true,
            notify_module_updates: true,
            notify_messages: true,
            notify_announcements: true,
            notify_sales: true,
            quiet_hours_enabled: true,
            quiet_start_hour: cfg.default_quiet_start,
            quiet_end_hour: cfg.default_quiet_end,
            timezone_offset_min: 180,
        },
    };

    let devices = devices_res?
        .into_iter()
        .map(
            |(id, platform, device_label, last_success, created_at, fail_count)| PushDeviceRow {
                id: id.to_string(),
                platform: match platform.as_str() {
                    "ios_pwa" => "iOS PWA".to_owned(),
                    "android" => "Android".to_owned(),
                    _ => "Desktop".to_owned(),
                },
                device_label,
                last_success: last_success.unwrap_or_default(),
                created_at,
                fail_count,
            },
        )
        .collect();

    let items = items_res?
        .into_iter()
        .map(
            |(id, category, severity, title, body, href, created_at, is_unread)| NotifyInboxItemRow {
                id: id.to_string(),
                category_label: category_label_ru(&category).to_owned(),
                severity,
                title,
                body,
                href,
                created_at,
                is_unread,
            },
        )
        .collect();

    Ok((
        StatusCode::OK,
        no_store_headers(),
        HtmlTemplate(CustomerNotificationsTemplate {
            hidden_types: sqlx::query_scalar("SELECT substr(k,length(push_role($1))+2) FROM site_push_settings CROSS JOIN unnest(disabled_types) k WHERE starts_with(k,push_role($1)||'_')").bind(user.id).fetch_all(&state.db).await?,
            lang,
            is_seller: user.is_seller,
            notice: query.notice,
            push_enabled_globally: cfg.web_push_enabled,
            push_keys_ready: cfg.ready(),
            vapid_public_key: if cfg.ready() {
                cfg.vapid_public_key.clone()
            } else {
                String::new()
            },
            pwa_install_enabled: cfg.pwa_install_prompt,
            prefs,
            devices,
            items,
            unread_count: unread_res.unwrap_or(0),
            newsletter: {
                let nl = crate::services::newsletter::load_user_state(&state.db, user.id).await?;
                match nl {
                    Some(row) => miropencart_templates::NewsletterAccountView {
                        has_email: true,
                        email: row.email,
                        status: row.status,
                        topic_digest_blog: row.topic_digest_blog,
                        topic_site_news: row.topic_site_news,
                        topic_exchange_demand: row.topic_exchange_demand,
                        cadence: row.cadence,
                        confirmed_at: row.confirmed_at.unwrap_or_default(),
                    },
                    None => miropencart_templates::NewsletterAccountView {
                        has_email: user.email.is_some(),
                        email: user.email.clone().unwrap_or_default(),
                        status: "none".to_owned(),
                        topic_digest_blog: false,
                        topic_site_news: false,
                        topic_exchange_demand: false,
                        cadence: "weekly".to_owned(),
                        confirmed_at: String::new(),
                    },
                }
            },
        }),
    )
        .into_response())
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct SavePrefsForm {
    pub notify_orders_billing: Option<String>,
    pub notify_module_updates: Option<String>,
    pub notify_messages: Option<String>,
    pub notify_announcements: Option<String>,
    pub notify_sales: Option<String>,
    pub quiet_hours_enabled: Option<String>,
    pub quiet_start_hour: i16,
    pub quiet_end_hour: i16,
    pub timezone_offset_min: i16,
}

/// `POST /account/notifications/prefs`
pub async fn save_prefs(
    State(state): State<AppState>,
    headers: HeaderMap,
    Form(form): Form<SavePrefsForm>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let user = customer::current(&state, &headers)
        .await?
        .ok_or(AppError::Unauthorized)?;

    let q_start = form.quiet_start_hour.clamp(0, 23);
    let q_end = form.quiet_end_hour.clamp(0, 23);
    let tz = form.timezone_offset_min.clamp(-720, 840);
    let notify_sales = if user.is_seller {
        form.notify_sales.is_some()
    } else {
        true
    };

    sqlx::query(
        "INSERT INTO user_notification_prefs
            (user_id, notify_orders_billing, notify_module_updates, notify_messages,
             notify_announcements, notify_sales, quiet_hours_enabled,
             quiet_start_hour, quiet_end_hour, timezone_offset_min, updated_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, now())
         ON CONFLICT (user_id) DO UPDATE
           SET notify_orders_billing = CASE WHEN push_role($1)||'_orders_billing'=ANY((SELECT disabled_types FROM site_push_settings WHERE id=1)::text[]) THEN user_notification_prefs.notify_orders_billing ELSE excluded.notify_orders_billing END,
               notify_module_updates = CASE WHEN push_role($1)||'_module_updates'=ANY((SELECT disabled_types FROM site_push_settings WHERE id=1)::text[]) THEN user_notification_prefs.notify_module_updates ELSE excluded.notify_module_updates END,
               notify_messages = CASE WHEN push_role($1)||'_messages'=ANY((SELECT disabled_types FROM site_push_settings WHERE id=1)::text[]) THEN user_notification_prefs.notify_messages ELSE excluded.notify_messages END,
               notify_announcements = CASE WHEN push_role($1)||'_announcements'=ANY((SELECT disabled_types FROM site_push_settings WHERE id=1)::text[]) THEN user_notification_prefs.notify_announcements ELSE excluded.notify_announcements END,
               notify_sales = CASE WHEN $11 AND NOT (push_role($1)||'_sales'=ANY((SELECT disabled_types FROM site_push_settings WHERE id=1)::text[])) THEN excluded.notify_sales ELSE user_notification_prefs.notify_sales END,
               quiet_hours_enabled = excluded.quiet_hours_enabled,
               quiet_start_hour = excluded.quiet_start_hour,
               quiet_end_hour = excluded.quiet_end_hour,
               timezone_offset_min = excluded.timezone_offset_min,
               updated_at = now()",
    )
    .bind(user.id)
    .bind(form.notify_orders_billing.is_some())
    .bind(form.notify_module_updates.is_some())
    .bind(form.notify_messages.is_some())
    .bind(form.notify_announcements.is_some())
    .bind(notify_sales)
    .bind(form.quiet_hours_enabled.is_some())
    .bind(q_start)
    .bind(q_end)
    .bind(tz)
    .bind(user.is_seller)
    .execute(&state.db)
    .await?;

    Ok(Redirect::to("/account/notifications?notice=prefs_saved").into_response())
}

/// `POST /account/notifications/devices/{id}/revoke`
pub async fn revoke_device(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let user = customer::current(&state, &headers)
        .await?
        .ok_or(AppError::Unauthorized)?;

    sqlx::query(
        "UPDATE web_push_subscriptions
         SET revoked_at = now(), updated_at = now()
         WHERE id = $1 AND user_id = $2",
    )
    .bind(id)
    .bind(user.id)
    .execute(&state.db)
    .await?;

    Ok(Redirect::to("/account/notifications?notice=device_revoked").into_response())
}

/// `GET /admin/announcements`
pub async fn admin_index(
    State(state): State<AppState>,
    Extension(actor): Extension<AdminSession>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Query(query): Query<NoticeQuery>,
) -> Result<Response, AppError> {
    let cfg_fut = web_push::load_runtime_config(&state.db);
    let stats_fut = sqlx::query_as::<_, (i64, i64, i64, i64, i64, i64, i64)>(
        "SELECT
            (SELECT count(*) FROM web_push_subscriptions WHERE revoked_at IS NULL),
            (SELECT count(*) FROM web_push_subscriptions WHERE revoked_at IS NULL AND platform = 'ios_pwa'),
            (SELECT count(*) FROM web_push_subscriptions WHERE revoked_at IS NULL AND platform = 'android'),
            (SELECT count(*) FROM web_push_subscriptions WHERE revoked_at IS NULL AND platform = 'desktop'),
            (SELECT count(*) FROM web_push_outbox WHERE state = 'sent' AND sent_at >= now() - interval '24 hours'),
            (SELECT count(*) FROM web_push_outbox WHERE state = 'failed' AND created_at >= now() - interval '24 hours'),
            (SELECT count(*) FROM web_push_outbox WHERE state IN ('pending', 'sending'))",
    )
    .fetch_one(&state.db);

    #[allow(clippy::type_complexity)]
    let list_fut = sqlx::query(
        "SELECT id, code, title, body, cta_label, cta_href, severity, audience,
                channel_banner, channel_inbox, channel_push, channel_messenger, active,
                to_char(starts_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY HH24:MI'),
                to_char(ends_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY HH24:MI'),
                impressions_count, dismissals_count, clicks_count,
                to_char(inbox_dispatched_at AT TIME ZONE 'Europe/Moscow', 'DD.MM HH24:MI'),
                to_char(push_dispatched_at AT TIME ZONE 'Europe/Moscow', 'DD.MM HH24:MI')
         FROM site_announcements
         ORDER BY created_at DESC
         LIMIT 50",
    ).try_map(|row: sqlx::postgres::PgRow| { use sqlx::Row; Ok((row.try_get::<Uuid,_>(0)?,row.try_get::<String,_>(1)?,row.try_get::<String,_>(2)?,row.try_get::<String,_>(3)?,row.try_get::<String,_>(4)?,row.try_get::<String,_>(5)?,row.try_get::<String,_>(6)?,row.try_get::<String,_>(7)?,row.try_get::<bool,_>(8)?,row.try_get::<bool,_>(9)?,row.try_get::<bool,_>(10)?,row.try_get::<bool,_>(11)?,row.try_get::<bool,_>(12)?,row.try_get::<String,_>(13)?,row.try_get::<Option<String>,_>(14)?,row.try_get::<i64,_>(15)?,row.try_get::<i64,_>(16)?,row.try_get::<i64,_>(17)?,row.try_get::<Option<String>,_>(18)?,row.try_get::<Option<String>,_>(19)?)) })
    .fetch_all(&state.db);

    let (cfg, stats_res, list_res) = tokio::join!(cfg_fut, stats_fut, list_fut);
    let (active_devices, ios_pwa_devices, android_devices, desktop_devices, sent_24h, failed_24h, queued_now) =
        stats_res?;

    let announcements = list_res?
        .into_iter()
        .map(
            |(
                id,
                code,
                title,
                body,
                cta_label,
                cta_href,
                severity,
                audience,
                ch_banner,
                ch_inbox,
                ch_push,
                ch_msg,
                active,
                starts_at,
                ends_at,
                impressions_count,
                dismissals_count,
                clicks_count,
                inbox_sent_at,
                push_sent_at,
            )| {
                let mut ch = Vec::new();
                if ch_banner {
                    ch.push("Баннер");
                }
                if ch_inbox {
                    ch.push("Колокольчик");
                }
                if ch_push {
                    ch.push("Web Push");
                }
                if ch_msg {
                    ch.push("TG/MAX");
                }
                AdminAnnouncementRow {
                    id: id.to_string(),
                    code,
                    title,
                    body,
                    cta_label,
                    cta_href,
                    severity,
                    audience_label: match audience.as_str() {
                        "buyers" => "Покупатели",
                        "sellers" => "Авторы модулей",
                        "subscribers" => "Подписчики",
                        _ => "Вся площадка",
                    }
                    .to_owned(),
                    audience,
                    channels_label: if ch.is_empty() {
                        "Без каналов".to_owned()
                    } else {
                        ch.join(" + ")
                    },
                    active,
                    starts_at,
                    ends_at: ends_at.unwrap_or_default(),
                    impressions_count,
                    dismissals_count,
                    clicks_count,
                    inbox_sent_at: inbox_sent_at.unwrap_or_default(),
                    push_sent_at: push_sent_at.unwrap_or_default(),
                }
            },
        )
        .collect();

    let env_override_active = std::env::var("VAPID_PUBLIC_KEY")
        .is_ok_and(|v| !v.trim().is_empty())
        && std::env::var("VAPID_PRIVATE_PKCS8_B64").is_ok_and(|v| !v.trim().is_empty());

    Ok((
        StatusCode::OK,
        no_store_headers(),
        HtmlTemplate(AdminAnnouncementsTemplate {
            disabled_types: sqlx::query_scalar("SELECT disabled_types FROM site_push_settings WHERE id=1").fetch_one(&state.db).await?,
            lang,
            route: "/admin/announcements".to_owned(),
            is_owner: actor.user_id == OWNER,
            notice: query.notice,
            error: query.error,
            pwa_install_prompt: cfg.pwa_install_prompt,
            web_push_enabled: cfg.web_push_enabled,
            vapid_subject: cfg.vapid_subject.clone(),
            vapid_public_key: cfg.vapid_public_key.clone(),
            vapid_ready: cfg.ready(),
            env_override_active,
            daily_broadcast_limit: cfg.daily_broadcast_limit,
            default_quiet_start: cfg.default_quiet_start,
            default_quiet_end: cfg.default_quiet_end,
            stats: AdminPushStats {
                active_devices,
                ios_pwa_devices,
                android_devices,
                desktop_devices,
                sent_24h,
                failed_24h,
                queued_now,
            },
            announcements,
        }),
    )
        .into_response())
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct CreateAnnouncementForm {
    pub title: String,
    pub code: String,
    pub body: String,
    pub cta_label: String,
    pub cta_href: String,
    pub severity: String,
    pub audience: String,
    pub channel_banner: Option<String>,
    pub channel_inbox: Option<String>,
    pub channel_push: Option<String>,
    pub channel_messenger: Option<String>,
    pub respect_quiet_hours: Option<String>,
    pub dismissible: Option<String>,
    pub active: Option<String>,
    pub ttl_hours: i32,
    pub priority: i32,
}

/// `POST /admin/announcements/create`
pub async fn admin_create_announcement(
    State(state): State<AppState>,
    Extension(_actor): Extension<AdminSession>,
    headers: HeaderMap,
    Form(form): Form<CreateAnnouncementForm>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;

    let title: String = form.title.trim().chars().take(140).collect();
    let body: String = form.body.trim().chars().take(500).collect();
    if title.is_empty() || body.is_empty() {
        return Err(AppError::BadRequest(
            "Заголовок и текст объявления обязательны.".into(),
        ));
    }

    let cta_label: String = form.cta_label.trim().chars().take(40).collect();
    let cta_href = safe_cta_href(&form.cta_href)?;
    let severity = match form.severity.as_str() {
        "warning" | "critical" => form.severity.as_str(),
        _ => "info",
    };
    let audience = match form.audience.as_str() {
        "buyers" | "sellers" | "subscribers" => form.audience.as_str(),
        _ => "all",
    };

    let ann_id = Uuid::now_v7();
    let mut code = sanitize_slug(&form.code);
    if code.is_empty() {
        let short_id = &ann_id.simple().to_string()[..12];
        code = format!("ann-{short_id}");
    }

    let ch_banner = form.channel_banner.is_some();
    let ch_inbox = form.channel_inbox.is_some();
    let ch_push = form.channel_push.is_some();
    let ch_messenger = form.channel_messenger.is_some();
    let respect_quiet = form.respect_quiet_hours.is_some();
    let dismissible = form.dismissible.is_some();
    let active = form.active.is_some();
    let ttl_hours = form.ttl_hours.clamp(0, 8760);
    let priority = form.priority.clamp(1, 999);

    let insert_res = sqlx::query(
        "INSERT INTO site_announcements
            (id, code, title, body, cta_label, cta_href, severity, audience,
             channel_banner, channel_inbox, channel_push, channel_messenger,
             respect_quiet_hours, dismissible, priority, active, ends_at)
         VALUES
            ($1, $2, $3, $4, $5, $6, $7, $8,
             $9, $10, $11, $12,
             $13, $14, $15, $16,
             CASE WHEN $17 > 0 THEN now() + make_interval(hours => $17) ELSE NULL END)",
    )
    .bind(ann_id)
    .bind(&code)
    .bind(&title)
    .bind(&body)
    .bind(&cta_label)
    .bind(&cta_href)
    .bind(severity)
    .bind(audience)
    .bind(ch_banner)
    .bind(ch_inbox)
    .bind(ch_push)
    .bind(ch_messenger)
    .bind(respect_quiet)
    .bind(dismissible)
    .bind(priority)
    .bind(active)
    .bind(ttl_hours)
    .execute(&state.db)
    .await;

    if let Err(err) = insert_res {
        let msg = url_encode_query(&err.to_string());
        return Ok(Redirect::to(&format!("/admin/announcements?error={msg}")).into_response());
    }

    bump_layout_everywhere(&state).await;

    if active && (ch_inbox || ch_push || ch_messenger) {
        let st = state.clone();
        tokio::spawn(async move {
            let _ = notifications_hub::broadcast_announcement(&st, ann_id).await;
        });
    }

    Ok(Redirect::to("/admin/announcements?notice=created").into_response())
}

/// `POST /admin/announcements/{id}/toggle`
pub async fn admin_toggle_announcement(
    State(state): State<AppState>,
    Extension(_actor): Extension<AdminSession>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    sqlx::query(
        "UPDATE site_announcements SET active = NOT active, updated_at = now() WHERE id = $1",
    )
    .bind(id)
    .execute(&state.db)
    .await?;
    bump_layout_everywhere(&state).await;
    Ok(Redirect::to("/admin/announcements?notice=toggled").into_response())
}

/// `POST /admin/announcements/{id}/broadcast`
pub async fn admin_broadcast_announcement(
    State(state): State<AppState>,
    Extension(_actor): Extension<AdminSession>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let st = state.clone();
    tokio::spawn(async move {
        let _ = notifications_hub::broadcast_announcement(&st, id).await;
    });
    Ok(Redirect::to("/admin/announcements?notice=broadcasted").into_response())
}

/// `POST /admin/announcements/{id}/delete`
pub async fn admin_delete_announcement(
    State(state): State<AppState>,
    Extension(_actor): Extension<AdminSession>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    sqlx::query("DELETE FROM site_announcements WHERE id = $1")
        .bind(id)
        .execute(&state.db)
        .await?;
    bump_layout_everywhere(&state).await;
    Ok(Redirect::to("/admin/announcements?notice=deleted").into_response())
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct SavePushSettingsForm {
    pub buyer_orders_billing: Option<String>,
    pub buyer_module_updates: Option<String>,
    pub buyer_messages: Option<String>,
    pub buyer_announcements: Option<String>,
    pub buyer_system: Option<String>,
    pub seller_orders_billing: Option<String>,
    pub seller_module_updates: Option<String>,
    pub seller_messages: Option<String>,
    pub seller_announcements: Option<String>,
    pub seller_sales: Option<String>,
    pub seller_system: Option<String>,
    pub owner_orders_billing: Option<String>,
    pub owner_module_updates: Option<String>,
    pub owner_messages: Option<String>,
    pub owner_announcements: Option<String>,
    pub owner_sales: Option<String>,
    pub owner_system: Option<String>,

    pub web_push_enabled: Option<String>,
    pub pwa_install_prompt: Option<String>,
    pub vapid_subject: String,
    pub daily_broadcast_limit: i16,
    pub default_quiet_start: i16,
    pub default_quiet_end: i16,
}

/// `POST /admin/announcements/push-settings`
pub async fn admin_save_push_settings(
    State(state): State<AppState>,
    Extension(actor): Extension<AdminSession>,
    headers: HeaderMap,
    Form(form): Form<SavePushSettingsForm>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    if actor.user_id != OWNER {
        return Err(AppError::Forbidden);
    }

    let mut disabled = Vec::<String>::new();
    if form.buyer_orders_billing.is_none() { disabled.push("buyer_orders_billing".into()); }
    if form.buyer_module_updates.is_none() { disabled.push("buyer_module_updates".into()); }
    if form.buyer_messages.is_none() { disabled.push("buyer_messages".into()); }
    if form.buyer_announcements.is_none() { disabled.push("buyer_announcements".into()); }
    if form.buyer_system.is_none() { disabled.push("buyer_system".into()); }
    if form.seller_orders_billing.is_none() { disabled.push("seller_orders_billing".into()); }
    if form.seller_module_updates.is_none() { disabled.push("seller_module_updates".into()); }
    if form.seller_messages.is_none() { disabled.push("seller_messages".into()); }
    if form.seller_announcements.is_none() { disabled.push("seller_announcements".into()); }
    if form.seller_sales.is_none() { disabled.push("seller_sales".into()); }
    if form.seller_system.is_none() { disabled.push("seller_system".into()); }
    if form.owner_orders_billing.is_none() { disabled.push("owner_orders_billing".into()); }
    if form.owner_module_updates.is_none() { disabled.push("owner_module_updates".into()); }
    if form.owner_messages.is_none() { disabled.push("owner_messages".into()); }
    if form.owner_announcements.is_none() { disabled.push("owner_announcements".into()); }
    if form.owner_sales.is_none() { disabled.push("owner_sales".into()); }
    if form.owner_system.is_none() { disabled.push("owner_system".into()); }
    let subject = form.vapid_subject.trim();
    if !subject.starts_with("mailto:") && !subject.starts_with("https://") {
        return Ok(Redirect::to(
            "/admin/announcements?error=VAPID+Subject+должен+начинаться+с+mailto:+или+https://",
        )
        .into_response());
    }

    let push_on = form.web_push_enabled.is_some();
    let install_on = form.pwa_install_prompt.is_some();
    let limit = form.daily_broadcast_limit.clamp(1, 20);
    let q_start = form.default_quiet_start.clamp(0, 23);
    let q_end = form.default_quiet_end.clamp(0, 23);

    sqlx::query(
        "UPDATE site_push_settings
         SET disabled_types=$8, web_push_enabled = $1,
             pwa_install_prompt = $2,
             vapid_subject = $3,
             daily_broadcast_limit = $4,
             default_quiet_start = $5,
             default_quiet_end = $6,
             generation = generation + 1,
             updated_at = now(),
             updated_by = $7
         WHERE id = 1",
    )
    .bind(push_on)
    .bind(install_on)
    .bind(subject)
    .bind(limit)
    .bind(q_start)
    .bind(q_end)
    .bind(actor.user_id)
    .bind(disabled)
    .execute(&state.db)
    .await?;

    web_push::invalidate_settings_cache().await;
    bump_layout_everywhere(&state).await;
    Ok(Redirect::to("/admin/announcements?notice=push_saved").into_response())
}

/// `POST /admin/announcements/vapid/rotate`
pub async fn admin_rotate_vapid(
    State(state): State<AppState>,
    Extension(actor): Extension<AdminSession>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    if actor.user_id != OWNER {
        return Err(AppError::Forbidden);
    }

    if let Err(err) =
        web_push::ensure_or_rotate_vapid_keys(&state.db, Some(actor.user_id), true).await
    {
        let encoded = url_encode_query(&err.to_string());
        return Ok(Redirect::to(&format!("/admin/announcements?error={encoded}")).into_response());
    }

    web_push::invalidate_settings_cache().await;
    bump_layout_everywhere(&state).await;
    Ok(Redirect::to("/admin/announcements?notice=vapid_rotated").into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_cta_and_platform_cleanly() {
        assert_eq!(safe_cta_href("/news/v29").unwrap(), "/news/v29");
        assert_eq!(
            safe_cta_href("https://miropencart.ru/catalog").unwrap(),
            "https://miropencart.ru/catalog"
        );
        assert!(safe_cta_href("//evil.example").is_err());
        assert!(safe_cta_href("javascript:alert(1)").is_err());
        assert_eq!(detect_platform("Mozilla/5.0 (iPhone; CPU iPhone OS 18_2)", None), "ios_pwa");
        assert_eq!(detect_platform("Mozilla/5.0 (Linux; Android 15)", None), "android");
        assert_eq!(detect_platform("Mozilla/5.0 (Windows NT 10.0)", None), "desktop");
        assert_eq!(sanitize_slug("Release 2026 / 12!"), "release-2026-12");
    }
}
