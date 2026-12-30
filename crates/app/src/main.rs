mod config;
mod asset_links;
mod delivery;
mod error;
mod recovery;
mod monitor;
mod i18n;
mod routes;
mod services;
mod priority;
mod state;

use axum::{
    Router,
    body::Body,
    extract::{Request, State},
    http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header, uri::Authority},
    middleware,
    response::{IntoResponse, Response},
    serve::ListenerExt,
};
use http_body_util::BodyExt;
use sqlx::postgres::PgPoolOptions;
use std::{
    collections::HashSet,
    net::SocketAddr,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{sync::Semaphore, task::JoinSet};
use tower_http::trace::TraceLayer;
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt};

use crate::{
    config::AppConfig,
    services::cache::{CachedPage, Encoding, PageKey, PageScope, SiteCache},
    state::AppState,
};

const MAX_CACHED_PAGE_BYTES: usize = 2 * 1024 * 1024;

struct RevalidateGuard {
    cache: Arc<SiteCache>,
    key: PageKey,
}

impl Drop for RevalidateGuard {
    fn drop(&mut self) {
        self.cache.finish_revalidate(&self.key);
    }
}

fn is_guest_request(st: &AppState, headers: &HeaderMap) -> bool {
    routes::session::Kind::Customer.value(st, headers).is_none()
        && routes::session::Kind::Admin.value(st, headers).is_none()
        && routes::session::Kind::AdminPending.value(st, headers).is_none()
        && !routes::visitor::has_cookie(st, headers)
}

fn set_normalized_uri(req: &mut Request, path: &str, query: &str) {
    let raw = if query.is_empty() {
        path.to_owned()
    } else {
        format!("{path}?{query}")
    };
    if let Ok(uri) = raw.parse::<axum::http::Uri>() {
        *req.uri_mut() = uri;
    }
}

fn apply_encoding_header(req: &mut Request, encoding: Encoding) {
    match encoding {
        Encoding::Identity => {
            req.headers_mut().remove(header::ACCEPT_ENCODING);
        }
        _ => {
            req.headers_mut().insert(
                header::ACCEPT_ENCODING,
                HeaderValue::from_static(encoding.header_value()),
            );
        }
    }
}

fn build_internal_request(
    path: &str,
    query: &str,
    host: Option<&HeaderValue>,
    encoding: Encoding,
    hx_request: bool,
    lang: &str,
) -> Option<Request> {
    let uri = if query.is_empty() {
        path.to_owned()
    } else {
        format!("{path}?{query}")
    };
    let mut builder = Request::builder().method(Method::GET).uri(&uri);
    if let Some(host_hdr) = host {
        builder = builder.header(header::HOST, host_hdr.clone());
    }
    if encoding != Encoding::Identity {
        builder = builder.header(header::ACCEPT_ENCODING, encoding.header_value());
    }
    if hx_request {
        builder = builder.header("hx-request", "true");
    }
    let mut req = builder.body(Body::empty()).ok()?;
    req.extensions_mut().insert(i18n::ActiveLang(lang.to_owned()));
    Some(req)
}

#[allow(clippy::too_many_arguments)]
async fn render_dynamic(
    st: AppState,
    main_svc: Router,
    docs_svc: Router,
    on_docs: bool,
    req: Request,
    reading: bool,
    explicit: Option<String>,
    path: String,
    language: String,
    apply_locale_cookie: bool,
) -> Response {
    let layout = match routes::presentation::route(&st, on_docs, &path).await {
        Ok(layout) => layout,
        Err(error) => return error.into_response(),
    };
    if reading
        && (matches!(
            path.as_str(),
            "/robots.txt"
                | "/sitemap.xml"
                | "/llms.txt"
                | "/indexnow-key.txt"
                | "/news/rss.xml"
                | "/news/dzen.xml"
                | "/speculation-rules.json"
                | "/manifest.webmanifest"
                | "/sw.js"
        ) || path.starts_with("/sitemaps/"))
    {
        if explicit.is_some() && path == "/news/rss.xml" {
            return axum::response::Redirect::permanent("/news/rss.xml").into_response();
        }
        return tower::ServiceExt::oneshot(if on_docs { docs_svc } else { main_svc }, req)
            .await
            .unwrap_or_else(|e| match e {});
    }
    let check_customer = reading && !on_docs && !path.starts_with("/api/");
    let check_admin = check_customer && !path.starts_with("/admin");
    let (customer, admin_viewer) = if check_customer {
        let cust_fut = routes::customer::current(&st, req.headers());
        let headers = req.headers();
        let admin_fut = async {
            if check_admin {
                routes::auth::admin_viewer(&st, headers).await
            } else {
                Ok(None)
            }
        };
        match tokio::try_join!(cust_fut, admin_fut) {
            Ok(pair) => pair,
            Err(error) => return error.into_response(),
        }
    } else {
        (None, None)
    };
    let signed_in = customer.is_some();
    let is_admin = admin_viewer.is_some();
    let is_seller = customer.as_ref().is_some_and(|c| c.is_seller)
        || admin_viewer.as_ref().is_some_and(|(_, _, seller,_)| *seller);
    let viewer_name = if path.starts_with("/seller/") || path == "/seller" {
        admin_viewer
            .as_ref()
            .map(|(_, name, _,_)| name.clone())
            .or_else(|| customer.as_ref().map(|c| c.display_name.clone()))
            .unwrap_or_default()
    } else {
        customer
            .as_ref()
            .map(|c| c.display_name.clone())
            .or_else(|| admin_viewer.as_ref().map(|(_, name, _,_)| name.clone()))
            .unwrap_or_default()
    };
    let mut page = if reading {
        match i18n::page(&st, on_docs, &path, req.uri().query(), language, signed_in).await {
            Ok(page) => page,
            Err(error) => return error.into_response(),
        }
    } else {
        miropencart_templates::locale::Page {
            locale: language,
            on_docs,
            route: path.clone(),
            active_section: miropencart_templates::locale::section_for_route(on_docs, &path).into(),
            docs_origin: st.config.docs_origin.as_str().trim_end_matches('/').into(),
            ..Default::default()
        }
    };
    page.news_feed = layout.page("news");
    page.is_seller = is_seller;
    page.is_admin = is_admin;
    page.viewer_photo = if is_admin && (!signed_in || path.starts_with("/seller/") || path=="/seller") {
        admin_viewer.as_ref().map(|a|a.3.clone()).unwrap_or_default()
    } else { customer.as_ref().map(|u|u.photo.clone()).unwrap_or_default() };
    page.viewer_name = viewer_name;
    if signed_in && let Some(key) = routes::session::Kind::Customer.digest(&st,req.headers()) {
        use sha2::{Digest,Sha256};
        page.live_scope = Sha256::new().chain_update(b"miro:live:v1").chain_update(key)
            .finalize()[..16].iter().map(|b|format!("{b:02x}")).collect();
    }
    // Private authoring routes only. Never expose a cookie or its authentication digest.
    if reading && (path.starts_with("/seller/modules/") || path.starts_with("/admin/modules/")
        || matches!(path.as_str(), "/admin/blog" | "/admin/news") || path.starts_with("/admin/blog/")) {
        use routes::session::Kind;
        use sha2::{Digest, Sha256};
        let admin = Kind::Admin.digest(&st, req.headers());
        let buyer = Kind::Customer.digest(&st, req.headers());
        if admin.is_some() || buyer.is_some() {
            page.writing_key = Sha256::new()
                .chain_update(b"miro:writing:session:v1")
                .chain_update(admin.unwrap_or_default())
                .chain_update(buyer.unwrap_or_default())
                .chain_update(path.as_bytes()).finalize().iter().map(|b| format!("{b:02x}")).collect();
        }
    }
    let secure = if on_docs {
        st.config.docs_origin.scheme() == "https"
    } else {
        st.config.primary_origin.scheme() == "https"
    };
    let private_locale = reading && !on_docs && (path.starts_with("/auth/") || path == "/account");
    let page_noindex = page.noindex;
    let service = async move {
        let mut response = tower::ServiceExt::oneshot(if on_docs { docs_svc } else { main_svc }, req)
            .await
            .unwrap_or_else(|e| match e {});
        delivery::page_cache(on_docs, &path, signed_in || is_admin, &mut response);
        if page_noindex {
            response.headers_mut().insert(
                HeaderName::from_static("x-robots-tag"),
                HeaderValue::from_static("noindex, nofollow"),
            );
        }
        if apply_locale_cookie {
            if let Some(language) = explicit {
                i18n::set_preference(&mut response, &language, secure);
            } else if private_locale {
                i18n::set_preference(&mut response, "ru", secure);
            }
        }
        response
    };
    let render = routes::presentation::CURRENT.scope(layout, i18n::PAGE.scope(page, service));
    if check_customer {
        routes::customer::PAGE_CUSTOMER.scope(customer, render).await
    } else {
        render.await
    }
}

#[allow(clippy::too_many_arguments)]
async fn warm_single_page(
    st: &AppState,
    main_svc: &Router,
    docs_svc: &Router,
    on_docs: bool,
    host: Option<&HeaderValue>,
    path: &str,
    lang: &str,
    scope: PageScope,
    encoding: Encoding,
) -> bool {
    let key = PageKey {
        on_docs,
        path: Arc::from(path),
        query: Arc::from(""),
        lang: Arc::from(lang),
        hx_request: false,
        encoding,
        epoch: st.cache.scope_epoch(scope),
    };
    let Some(req) = build_internal_request(path, "", host, encoding, false, lang) else {
        return false;
    };
    let explicit = if lang == "ru" { None } else { Some(lang.to_owned()) };
    let response = render_dynamic(
        st.clone(),
        main_svc.clone(),
        docs_svc.clone(),
        on_docs,
        req,
        true,
        explicit,
        path.to_owned(),
        lang.to_owned(),
        false,
    )
    .await;
    if !services::cache::response_cacheable(scope, response.status(), response.headers()) {
        return false;
    }
    let (parts, body) = response.into_parts();
    if let Ok(collected) = body.collect().await {
        let bytes = collected.to_bytes();
        if bytes.len() <= MAX_CACHED_PAGE_BYTES {
            let cached = CachedPage::from_parts(parts.status, &parts.headers, bytes);
            st.cache.store_page(key, cached).await;
            return true;
        }
    }
    false
}

struct WarmupTarget {
    on_docs: bool,
    path: String,
    lang: String,
    scope: PageScope,
    encodings: &'static [Encoding],
}

async fn run_startup_warmup(worker_state: AppState, main_router: Router, docs_router: Router) {
    tokio::time::sleep(Duration::from_secs(2)).await;
    let started = Instant::now();
    let main_host = worker_state
        .config
        .primary_origin
        .host_str()
        .and_then(|h| HeaderValue::from_str(h).ok());
    let docs_host = worker_state
        .config
        .docs_origin
        .host_str()
        .and_then(|h| HeaderValue::from_str(h).ok());

    const CORE_ENCODINGS: &[Encoding] = &[
        Encoding::Zstd,
        Encoding::Brotli,
        Encoding::Gzip,
        Encoding::Identity,
    ];
    const PAGE_ENCODINGS: &[Encoding] = &[
        Encoding::Zstd,
        Encoding::Brotli,
        Encoding::Identity,
    ];

    let mut targets: Vec<WarmupTarget> = Vec::with_capacity(200);
    let mut seen: HashSet<(bool, String, String)> = HashSet::with_capacity(200);
    let mut push_target = |on_docs: bool, path: String, lang: &str, scope: PageScope, encodings: &'static [Encoding]| {
        if seen.insert((on_docs, path.clone(), lang.to_owned())) {
            targets.push(WarmupTarget {
                on_docs,
                path,
                lang: lang.to_owned(),
                scope,
                encodings,
            });
        }
    };

    // L1 config & feed warmup in parallel (prevents cold DB roundtrips on first visitor/crawler requests)
    let _ = tokio::join!(
        services::exchange::load_settings_cached(&worker_state),
        services::forum_ai::load_config(&worker_state),
        services::autopublish::load_graph_cached(&worker_state),
        services::autopublish::render_dzen_rss_cached(&worker_state),
        services::video_gateway::load_graph_cached(&worker_state),
        services::newsletter::load_settings_cached(&worker_state),
        services::ops::load_read_only_cached(&worker_state),
    );

    for &(path, scope) in &[
        ("/", PageScope::Home),
        ("/catalog", PageScope::Catalog),
        ("/exchange", PageScope::Exchange),
        ("/sitemap.xml", PageScope::Sitemap),
        ("/authors", PageScope::Authors),
        ("/blog", PageScope::Content),
        ("/news", PageScope::Content),
        ("/forum", PageScope::Forum),
    ] {
        push_target(false, path.to_owned(), "ru", scope, CORE_ENCODINGS);
    }
    push_target(true, "/".to_owned(), "ru", PageScope::Docs, CORE_ENCODINGS);

    // Run all 5 warmup target discovery queries concurrently
    let module_limit = services::cache::warmup_module_limit();
    let cats_fut = async {
        sqlx::query_scalar::<_, String>(
            "SELECT slug FROM categories WHERE published ORDER BY sort_order, name_ru, slug LIMIT 60",
        )
        .fetch_all(&worker_state.db)
        .await
        .unwrap_or_default()
    };
    let ints_fut = async {
        sqlx::query_scalar::<_, String>(
            "SELECT DISTINCT '/integrations/' || seo_transliterate_slug(p.integration, p.task)
             FROM module_match_profiles p
             JOIN modules m ON m.id = p.module_id AND m.status = 'published' AND NOT m.is_demo
             ORDER BY 1
             LIMIT 40",
        )
        .fetch_all(&worker_state.db)
        .await
        .unwrap_or_default()
    };
    let mods_fut = async {
        sqlx::query_as::<_, (String, bool)>(
            "SELECT m.slug,
                    EXISTS(
                        SELECT 1 FROM public_locale_ready r
                        WHERE NOT r.on_docs AND r.path = '/module/' || m.slug AND r.lang = 'en'
                    ) AS has_en
             FROM modules m
             WHERE m.status = 'published'
             ORDER BY m.is_featured DESC, m.sales_count DESC, m.updated_at DESC, m.created_at DESC
             LIMIT $1",
        )
        .bind(module_limit)
        .fetch_all(&worker_state.db)
        .await
        .unwrap_or_default()
    };
    let ex_fut = async {
        sqlx::query_scalar::<_, String>(
            "SELECT slug
             FROM exchange_tasks
             WHERE status = 'open' AND NOT is_private_nda AND visible_to_all_at <= now()
             ORDER BY is_urgent DESC, created_at DESC
             LIMIT 20",
        )
        .fetch_all(&worker_state.db)
        .await
        .unwrap_or_default()
    };
    let forum_fut = async {
        sqlx::query_as::<_, (String, String)>(
            "SELECT c.slug, t.slug
             FROM forum_topics t
             JOIN forum_categories c ON c.id = t.category_id
             WHERE NOT t.hidden
             ORDER BY t.has_solution DESC, t.votes_count DESC, t.last_post_at DESC
             LIMIT 25",
        )
        .fetch_all(&worker_state.db)
        .await
        .unwrap_or_default()
    };

    let (categories, integrations, modules, exchange_tasks, forum_topics) =
        tokio::join!(cats_fut, ints_fut, mods_fut, ex_fut, forum_fut);

    let cat_count = categories.len();
    for slug in categories {
        push_target(false, format!("/catalog/{slug}"), "ru", PageScope::Catalog, PAGE_ENCODINGS);
    }
    for hub in [
        "/catalog/opencart-4",
        "/catalog/ocstore-3",
        "/catalog/opencart-3",
        "/catalog/opencart-2-3",
        "/catalog/free",
    ] {
        push_target(false, hub.to_owned(), "ru", PageScope::Catalog, PAGE_ENCODINGS);
    }

    let int_count = integrations.len();
    for path in integrations {
        push_target(false, path, "ru", PageScope::Catalog, PAGE_ENCODINGS);
    }

    let module_count = modules.len();
    for (slug, has_en) in modules {
        let path = format!("/module/{slug}");
        push_target(false, path.clone(), "ru", PageScope::Module, PAGE_ENCODINGS);
        if has_en {
            push_target(false, path, "en", PageScope::Module, PAGE_ENCODINGS);
        }
    }

    let exchange_count = exchange_tasks.len();
    for slug in exchange_tasks {
        push_target(
            false,
            format!("/exchange/tasks/{slug}"),
            "ru",
            PageScope::Exchange,
            PAGE_ENCODINGS,
        );
    }

    let forum_count = forum_topics.len();
    for (cat, slug) in forum_topics {
        push_target(
            false,
            format!("/forum/{cat}/{slug}"),
            "ru",
            PageScope::Forum,
            PAGE_ENCODINGS,
        );
    }

    let concurrency = services::cache::warmup_concurrency();
    let permits = Arc::new(Semaphore::new(concurrency));
    let mut join_set = JoinSet::new();
    for target in targets {
        let sem = permits.clone();
        let st = worker_state.clone();
        let main_svc = main_router.clone();
        let docs_svc = docs_router.clone();
        let host = if target.on_docs {
            docs_host.clone()
        } else {
            main_host.clone()
        };
        join_set.spawn(async move {
            let Ok(_permit) = sem.acquire_owned().await else {
                return (0usize, 0usize);
            };
            let _slot = st.priority.admit().await;
            let mut ok_variants = 0usize;
            for &encoding in target.encodings {
                if warm_single_page(
                    &st,
                    &main_svc,
                    &docs_svc,
                    target.on_docs,
                    host.as_ref(),
                    &target.path,
                    &target.lang,
                    target.scope,
                    encoding,
                )
                .await
                {
                    ok_variants += 1;
                }
            }
            (usize::from(ok_variants > 0), ok_variants)
        });
    }

    let mut warmed_pages = 0usize;
    let mut warmed_variants = 0usize;
    while let Some(res) = join_set.join_next().await {
        if let Ok((p, v)) = res {
            warmed_pages += p;
            warmed_variants += v;
        }
    }

    tracing::info!(
        pages = warmed_pages,
        variants = warmed_variants,
        modules = module_count,
        categories = cat_count,
        integrations = int_count,
        exchange_tasks = exchange_count,
        forum_topics = forum_count,
        concurrency,
        elapsed_ms = started.elapsed().as_millis() as u64,
        "L2-кэш страниц прогрет после старта"
    );
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    dotenvy::dotenv().ok();

    tracing_subscriber::registry()
        .with(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info,sqlx=warn".into()),
        )
        .with(tracing_subscriber::fmt::layer())
        .init();

    let args: Vec<_> = std::env::args().skip(1).collect();
    if let [command, original, candidate] = args.as_slice()
        && command == "media-score"
    {
        let quality = services::media_quality::compare(original.as_ref(), candidate.as_ref())?;
        println!("{:.4} {}", quality.score, quality.alpha_exact);
        return Ok(());
    }

    let cfg = AppConfig::from_env()?;
    if args.as_slice() == ["http-monitor"] {
        return monitor::worker::run(cfg).await;
    }
    if args.as_slice() == ["newsroom-rehearse"] {
        let pool = PgPoolOptions::new()
            .max_connections(1)
            // The operator command spends most of its time waiting for the model.
            .after_release(|_, _| Box::pin(async { Ok(false) }))
            .connect(&cfg.database_url)
            .await?;
        let state = AppState::new(pool, cfg)?;
        return tokio::time::timeout(
            std::time::Duration::from_secs(1800),
            services::newsroom::rehearse(&state),
        )
        .await?;
    }
    cfg.check_release_storage()?;

    let http_pool_size = std::env::var("DB_POOL_SIZE")
        .ok()
        .and_then(|value| value.parse::<u32>().ok())
        .filter(|value| (4..=64).contains(value))
        .unwrap_or(24);
    let worker_pool_size = std::env::var("DB_WORKER_POOL_SIZE")
        .ok()
        .and_then(|value| value.parse::<u32>().ok())
        .filter(|value| (4..=16).contains(value))
        .unwrap_or(4);

    let pool = PgPoolOptions::new()
        .max_connections(http_pool_size)
        .min_connections(2.min(http_pool_size))
        .acquire_timeout(Duration::from_secs(5))
        .idle_timeout(Duration::from_secs(300))
        .max_lifetime(Duration::from_secs(1800))
        .after_connect(|conn, _meta| {
            Box::pin(async move {
                sqlx::raw_sql(
                    "SET application_name = 'miropencart-http'; \
                     SET statement_timeout = '8s'; \
                     SET lock_timeout = '3s'; \
                     SET idle_in_transaction_session_timeout = '15s'; \
                     SET jit = off;",
                )
                .execute(conn)
                .await?;
                Ok(())
            })
        })
        .connect(&cfg.database_url)
        .await?;

    // Накатываем миграции PostgreSQL 19 при старте
    let mut migration_db = <sqlx::PgConnection as sqlx::Connection>::connect(&cfg.database_url).await?;
    sqlx::migrate!("../../migrations").run(&mut migration_db).await?;
    drop(migration_db);

    match args.as_slice() {
        [command, focus] if command == "oss-discover" => {
            let state = AppState::new(pool, cfg)?;
            let key = if focus == "auto" { "" } else { focus };
            println!("{}", services::oss_autopilot::manual(&state, key, true).await?);
            return Ok(());
        }
        [command, first, second] if command == "oss-topic-check" => {
            let state = AppState::new(pool, cfg)?;
            return services::oss_topics::diagnose(&state, [first, second]).await;
        }
        [command] if command == "oss-ai-check" => {
            let state=AppState::new(pool,cfg)?;
            return routes::oss_watch::diagnostic(&state).await
        }
        [command] if command == "chat-ai-check" => {
            let state=AppState::new(pool,cfg)?;
            return routes::guardian::knowledge::diagnostic(&state).await
        }
        [command] if command == "migrate" => return Ok(()),
        [] => {}
        [command, path] if command == "media-import" => {
            use tokio::io::AsyncReadExt;
            let file = tokio::fs::File::open(path).await?;
            let mut input = Vec::new();
            file.take((services::media::MAX_INPUT + 1) as u64)
                .read_to_end(&mut input)
                .await?;
            let state = AppState::new(pool, cfg)?;
            let image = services::media::import(&state, None, &input, false).await?;
            println!("{}", serde_json::to_string(&image)?);
            return Ok(());
        }
        [command, username] if command == "set-admin-password" => {
            services::auth::set_admin_password(&pool, username).await?;
            println!("Пароль обновлён для {username}");
            return Ok(());
        }
        [command, username] if command == "issue-admin-enrollment-code" => {
            let code = services::auth::issue_admin_enrollment(&pool, username).await?;
            println!("{code}");
            return Ok(());
        }
        [command, model] if command == "activate-embeddings" => {
            let state = AppState::new(pool, cfg)?;
            services::catalog_ai::activate_embeddings(&state, model).await?;
            return Ok(());
        }
        [command, model] if command == "configure-easytokens" => {
            use std::io::Read;
            let mut secret = String::new();
            std::io::stdin().take(4097).read_to_string(&mut secret)?;
            anyhow::ensure!(!secret.trim().is_empty() && secret.len() <= 4096, "Ожидается API-ключ в стандартном вводе");
            let state = AppState::new(pool, cfg)?;
            let settings = services::ai_provider::Settings {
                model: model.to_owned(), docs: true, docs_voice: true, ..Default::default()
            };
            let provider = services::ai_provider::Provider::from_key(&state, settings.clone(), secret.trim().to_owned());
            anyhow::ensure!(provider.models().await?.contains(model), "Запрошенная модель недоступна с этим ключом");
            let sealed = services::ai_provider::seal(secret.trim())?;
            sqlx::query("INSERT INTO ai_settings (settings,secret_ciphertext) VALUES ($1,$2)
                ON CONFLICT (singleton) DO UPDATE SET settings=ai_settings.settings || excluded.settings,
                    secret_ciphertext=excluded.secret_ciphertext")
                .bind(serde_json::json!({"model": model, "docs": true, "docs_voice": true,
                    "audio_model": settings.audio_model}))
                .bind(sealed).execute(&state.db).await?;
            return Ok(());
        }
        _ => anyhow::bail!(
            "Использование: miropencart-app [migrate|set-admin-password|issue-admin-enrollment-code ЛОГИН|media-import ПУТЬ|configure-easytokens МОДЕЛЬ]"
        ),
    }

    let media_root = tokio::fs::canonicalize(&cfg.media_dir).await?;
    // Выделенный пул для фоновых воркеров, чтобы они не отбирали соединения у живых HTTP-запросов
    let worker_pool = PgPoolOptions::new()
        .max_connections(worker_pool_size)
        .acquire_timeout(Duration::from_secs(10))
        .idle_timeout(Duration::from_secs(300))
        .max_lifetime(Duration::from_secs(1800))
        .after_connect(|conn, _meta| {
            Box::pin(async move {
                sqlx::raw_sql(
                    "SET application_name = 'miropencart-worker'; \
                     SET statement_timeout = '60s'; \
                     SET lock_timeout = '5s'; \
                     SET idle_in_transaction_session_timeout = '60s'; \
                     SET jit = off;",
                )
                .execute(conn)
                .await?;
                Ok(())
            })
        })
        .connect(&cfg.database_url)
        .await?;
    let state = AppState::new(pool, cfg.clone())?;
    let worker_state = state.with_db(worker_pool);
    miropencart_templates::load_assets(&cfg.static_dir)?;
    asset_links::index(&media_root)?;

    // Фоновые воркеры работают через изолированный worker_state (общий SiteCache, отдельный PgPool)
    tokio::spawn(services::cache::epoch_sync_listener(worker_state.clone()));
    tokio::spawn(services::chat_hub::live_bus_listener(worker_state.clone()));
    tokio::spawn(routes::transfers::run(worker_state.clone()));
    tokio::spawn(services::ai_service::run_background_worker(worker_state.clone()));
    tokio::spawn(services::public_locales::scheduler(worker_state.clone()));
    tokio::spawn(services::indexnow::run(worker_state.clone()));
    tokio::spawn(services::promotion::run(worker_state.clone()));
    tokio::spawn(services::ai_growth::run(worker_state.clone()));
    tokio::spawn(services::forum_ai::run(worker_state.clone()));
    tokio::spawn(routes::author_notifications::check_existing(worker_state.clone()));
    tokio::spawn(routes::covers::worker(worker_state.clone()));
    tokio::spawn(routes::guardian::knowledge::worker(worker_state.clone()));
    tokio::spawn(routes::guardian::worker(worker_state.clone()));
    tokio::spawn(services::oss_autopilot::run_scheduler(worker_state.clone()));
    tokio::spawn(routes::oss_watch::worker(worker_state.clone()));
    tokio::spawn(services::author_notifications::worker(worker_state.clone()));
    tokio::spawn(services::dm_bridge::email_worker(worker_state.clone()));
    tokio::spawn(services::autopublish::worker(worker_state.clone()));
    tokio::spawn(services::video_gateway::worker(worker_state.clone()));
    tokio::spawn(services::press::worker(worker_state.clone()));
    tokio::spawn(services::newsroom::inbox::worker(worker_state.clone()));
    tokio::spawn(services::newsroom::worker(worker_state.clone()));
    tokio::spawn(services::newsletter::worker(worker_state.clone()));
    tokio::spawn(services::newsletter::live_listener(worker_state.clone()));
    tokio::spawn(services::ops::worker(worker_state.clone()));
    tokio::spawn(services::link_policy::worker(worker_state.clone()));
    tokio::spawn(services::ops::live_listener(worker_state.clone()));
    tokio::spawn(services::editorial_ai::worker(worker_state.clone()));
    tokio::spawn(services::licensing_hub::invalidation_listener(worker_state.clone()));
    tokio::spawn(routes::favorites::worker(worker_state.clone()));
    tokio::spawn(services::subscriptions::worker(worker_state.clone()));
    tokio::spawn(services::storage_hub::worker(worker_state.clone()));
    tokio::spawn(services::web_push::worker(worker_state.clone()));
    tokio::spawn(services::marketplace_activation::run(worker_state.clone()));
    tokio::spawn(routes::chat_bridge::worker(worker_state.clone()));
    tokio::spawn(services::payout_npd::run(worker_state.clone()));
    tokio::spawn(services::receipt_mail::worker(worker_state.clone()));
    tokio::spawn(routes::npd::worker(worker_state.clone()));
    tokio::spawn(routes::finance::credit_worker(worker_state.clone()));
    tokio::spawn(routes::finance::worker(worker_state.clone()));
    tokio::spawn(routes::payout_statement_sync::worker(worker_state.clone()));
    tokio::spawn(routes::staff_email::deliver_notices(worker_state.clone()));
    tokio::spawn(services::elba::worker::run(worker_state.clone()));
    tokio::spawn(services::seller_integrations::run(worker_state.clone()));
    tokio::spawn(services::russian_ca::run_auto_updater(worker_state.clone()));
    tokio::spawn(services::esignature::run_diadoc_roaming_autopilot(worker_state.clone()));
    tokio::spawn(routes::author_applications::deliver_decisions(worker_state.clone()));
    tokio::spawn(routes::admin_modules::deliver_notices(worker_state.clone()));
    tokio::spawn(services::release_scanner::run_worker(worker_state.clone()));
    tokio::spawn(services::video_metadata::run(worker_state.clone()));
    tokio::spawn(services::media::backfill_posters(worker_state.clone()));
    tokio::spawn(services::media::backfill_filmstrips(worker_state.clone()));
    tokio::spawn(services::media::backfill_catalog_variants(worker_state.clone()));
    tokio::spawn(services::media::backfill_social_previews(worker_state.clone()));
    if let Some(incoming) = std::env::var_os("MEDIA_INCOMING_DIR") {
        tokio::spawn(services::media::run_imports(worker_state.clone(), incoming.into()));
    }

    let (monitor_stop, monitor_writer) = monitor::start(&state).await?;
    let main_router = routes::main_router(state.clone());
    let docs_router = routes::docs_portal::router(state.clone());

    if services::cache::warmup_enabled() {
        tokio::spawn(run_startup_warmup(
            worker_state.clone(),
            main_router.clone(),
            docs_router.clone(),
        ));
    }

    // Host-based диспетчер: docs.miropencart.ru -> портал документации, miropencart.ru -> маркетплейс
    let file_routes = Router::new()
        .merge(
            Router::new()
                .nest_service("/static", delivery::assets(&cfg.static_dir))
                .layer(middleware::from_fn(delivery::static_cache)),
        )
        .merge(
            Router::new()
                .route("/img/{slug}/{id_ext}", axum::routing::get(routes::media::serve_seo_media))
                .with_state(state.clone()),
        )
        .merge(
            Router::new()
                .nest_service("/media", delivery::media(&media_root))
                .layer(middleware::map_response(delivery::media_cache))
                .layer(middleware::from_fn_with_state(state.clone(), routes::media::public_media)),
        )
        .layer(middleware::map_response(delivery::asset_vary));
    tokio::spawn(routes::vitals::flush_periodically());
    let app = Router::new()
        .route("/api/v1/vitals", axum::routing::post(routes::vitals::receive).layer(axum::extract::DefaultBodyLimit::max(256)))
        .route("/readyz", axum::routing::get(delivery::readiness))
        .merge(routes::media::legacy_covers())
        .merge(file_routes)
        .fallback(move |State(st): State<AppState>, mut req: Request| {
            let main_svc = main_router.clone();
            let docs_svc = docs_router.clone();
            async move {
                let host = req
                    .headers()
                    .get(header::HOST)
                    .and_then(|v| v.to_str().ok())
                    .and_then(|value| value.parse::<Authority>().ok());

                let on_docs = host
                    .as_ref()
                    .zip(st.config.docs_origin.host_str())
                    .is_some_and(|(host, docs)| host.host().eq_ignore_ascii_case(docs));
                let method = req.method().clone();
                let is_head = method == Method::HEAD;
                let reading = matches!(method, Method::GET | Method::HEAD);
                let explicit = i18n::dissect(on_docs, &mut req);
                let path = req.uri().path().to_owned();
                let mut language = req
                    .extensions()
                    .get::<i18n::ActiveLang>()
                    .map_or_else(|| "ru".into(), |lang| lang.0.clone());
                if let Some(lang) = &explicit {
                    language.clone_from(lang);
                } else if reading && !path.starts_with("/api/") {
                    language = "ru".into();
                }
                if path == "/api/v1/search/suggestions"
                    && let Some(lang) = req.headers().get(header::ACCEPT_LANGUAGE).and_then(|v| v.to_str().ok())
                {
                    language = i18n::detect_from_accept_language(lang).into();
                }
                req.extensions_mut().insert(i18n::ActiveLang(language.clone()));

                let secure = if on_docs {
                    st.config.docs_origin.scheme() == "https"
                } else {
                    st.config.primary_origin.scheme() == "https"
                };

                // L2 «Mini-LSCache»: предсжатые страницы в RAM только для гостей (без сессионных cookie)
                if reading
                    && let Some(scope) = services::cache::page_scope(on_docs, &path, req.uri().query())
                    // The forum has multiple fragments per URL. Keep them out of the document cache.
                    && !(matches!(scope,services::cache::PageScope::Forum) && req.headers().contains_key("hx-request"))
                    && is_guest_request(&st, req.headers())
                {
                    let encoding = Encoding::negotiate(req.headers());
                    let hx_request = req.headers().contains_key("hx-request");
                    let query = services::cache::normalize_query_for_route(on_docs, &path, req.uri().query());
                    let page_key = PageKey {
                        on_docs,
                        path: Arc::from(path.as_str()),
                        query: Arc::from(query.as_str()),
                        lang: Arc::from(language.as_str()),
                        hx_request,
                        encoding,
                        epoch: st.cache.scope_epoch(scope),
                    };

                    if let Some((cached, stale)) = st.cache.lookup_page(&page_key).await {
                        let mut response = cached.into_response(
                            is_head,
                            req.headers(),
                            if stale { "STALE" } else { "HIT" },
                        );
                        if let Some(lang) = &explicit {
                            i18n::set_preference(&mut response, lang, secure);
                        }
                        if stale && !is_head && st.cache.try_begin_revalidate(&page_key) {
                            let host_hdr = req.headers().get(header::HOST).cloned();
                            let bg_state = st.clone();
                            let bg_main = main_svc.clone();
                            let bg_docs = docs_svc.clone();
                            let bg_explicit = explicit.clone();
                            let bg_path = path.clone();
                            let bg_lang = language.clone();
                            let bg_key = page_key.clone();
                            tokio::spawn(async move {
                                let _guard = RevalidateGuard {
                                    cache: bg_state.cache.clone(),
                                    key: bg_key.clone(),
                                };
                                if let Some(bg_req) = build_internal_request(
                                    &bg_path,
                                    &query,
                                    host_hdr.as_ref(),
                                    encoding,
                                    hx_request,
                                    &bg_lang,
                                ) {
                                    let bg_resp = render_dynamic(
                                        bg_state.clone(),
                                        bg_main,
                                        bg_docs,
                                        on_docs,
                                        bg_req,
                                        true,
                                        bg_explicit,
                                        bg_path,
                                        bg_lang,
                                        false,
                                    )
                                    .await;
                                    if services::cache::response_cacheable(
                                        scope,
                                        bg_resp.status(),
                                        bg_resp.headers(),
                                    ) {
                                        let (parts, body) = bg_resp.into_parts();
                                        if let Ok(collected) = body.collect().await {
                                            let bytes = collected.to_bytes();
                                            if bytes.len() <= MAX_CACHED_PAGE_BYTES {
                                                let fresh = CachedPage::from_parts(
                                                    parts.status,
                                                    &parts.headers,
                                                    bytes,
                                                );
                                                bg_state.cache.store_page(bg_key, fresh).await;
                                            }
                                        }
                                    }
                                }
                            });
                        }
                        return Ok::<_, std::convert::Infallible>(response);
                    }

                    st.cache.record_page_miss();
                    let req_headers_for_etag = req.headers().clone();
                    req.headers_mut().remove(header::IF_NONE_MATCH);
                    req.headers_mut().remove(header::IF_MODIFIED_SINCE);
                    apply_encoding_header(&mut req, encoding);
                    // Render HEAD misses via GET internally so L2 cache is populated with ETag/Content-Length.
                    if is_head {
                        *req.method_mut() = Method::GET;
                    }
                    // Sanitize query on L2 miss so ad/referral noise (utm_*, erid, yclid, ref)
                    // never drops hreflang alternates or triggers noindex inside cached HTML.
                    set_normalized_uri(&mut req, &path, &query);

                    let mut response = render_dynamic(
                        st.clone(),
                        main_svc,
                        docs_svc,
                        on_docs,
                        req,
                        true,
                        explicit.clone(),
                        path,
                        language,
                        false,
                    )
                    .await;

                    if services::cache::response_cacheable(scope, response.status(), response.headers()) {
                        let (parts, body) = response.into_parts();
                        match body.collect().await {
                            Ok(collected) => {
                                let bytes = collected.to_bytes();
                                let cached = CachedPage::from_parts(parts.status, &parts.headers, bytes.clone());
                                let mut out = cached.into_response(is_head, &req_headers_for_etag, "MISS");
                                if bytes.len() <= MAX_CACHED_PAGE_BYTES {
                                    st.cache.store_page(page_key, cached).await;
                                }
                                if let Some(lang) = &explicit {
                                    i18n::set_preference(&mut out, lang, secure);
                                }
                                return Ok(out);
                            }
                            Err(error) => {
                                tracing::warn!(%error, "Не удалось буферизовать тело ответа для L2-кэша");
                                return Ok(StatusCode::INTERNAL_SERVER_ERROR.into_response());
                            }
                        }
                    }

                    if let Some(lang) = &explicit {
                        i18n::set_preference(&mut response, lang, secure);
                    }
                    response.headers_mut().insert(
                        HeaderName::from_static("x-miro-cache"),
                        HeaderValue::from_static("BYPASS"),
                    );
                    return Ok(response);
                }

                let req_headers_for_bypass = if reading {
                    Some(req.headers().clone())
                } else {
                    None
                };
                let mut response = render_dynamic(
                    st,
                    main_svc,
                    docs_svc,
                    on_docs,
                    req,
                    reading,
                    explicit,
                    path,
                    language,
                    true,
                )
                .await;
                if let Some(bypass_headers) = req_headers_for_bypass {
                    response = delivery::apply_public_html_etag(&bypass_headers, is_head, response).await;
                    if !response.headers().contains_key("x-miro-cache") {
                        response.headers_mut().insert(
                            HeaderName::from_static("x-miro-cache"),
                            HeaderValue::from_static("BYPASS"),
                        );
                    }
                }
                Ok::<_, std::convert::Infallible>(response)
            }
        })
        .layer(middleware::from_fn_with_state(
            state.clone(),
            i18n::detect_language_middleware,
        ))
        .layer(middleware::from_fn_with_state(state.clone(), recovery::browser))
        .layer(middleware::from_fn_with_state(state.clone(), monitor::observe))
        .layer(TraceLayer::new_for_http().make_span_with(|request: &Request| {
            tracing::debug_span!("http_request", method = %request.method())
        }))
        .with_state(state);

    let addr: SocketAddr = format!("{}:{}", cfg.app_host, cfg.app_port).parse()?;
    let listener = tokio::net::TcpListener::bind(addr).await?.tap_io(|stream| {
        if let Err(error) = stream.set_nodelay(true) {
            tracing::debug!(%error, "Не удалось включить TCP_NODELAY");
        }
    });
    tracing::info!(
        "Мир OpenCart запущен на http://{addr} (main: {}, docs: {}, http_pool={}, worker_pool={})",
        cfg.primary_origin,
        cfg.docs_origin,
        http_pool_size,
        worker_pool_size
    );
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            tokio::select! { _ = terminate.recv() => {}, _ = tokio::signal::ctrl_c() => {} }
        })
        .await?;
    let _ = monitor_stop.send(());
    monitor_writer.await?;
    Ok(())
}
