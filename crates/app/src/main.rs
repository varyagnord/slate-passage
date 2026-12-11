mod config;
mod delivery;
mod error;
mod recovery;
mod monitor;
mod i18n;
mod routes;
mod services;
mod state;

use axum::{
    Router,
    extract::{Request, State},
    http::{header, uri::Authority},
    middleware,
    serve::ListenerExt,
};
use sqlx::postgres::PgPoolOptions;
use std::net::SocketAddr;
use tower_http::trace::TraceLayer;
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt};

use crate::{config::AppConfig, state::AppState};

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
    if args.as_slice()==["http-monitor"] {return monitor::worker::run(cfg).await;}
    cfg.check_release_storage()?;

    let pool = PgPoolOptions::new()
        .max_connections(std::env::var("DB_POOL_SIZE").ok().and_then(|value| value.parse::<u32>().ok())
            .filter(|value| (1..=64).contains(value)).unwrap_or(24))
        .connect(&cfg.database_url)
        .await?;

    // Накатываем миграции PostgreSQL 19 при старте
    sqlx::migrate!("../../migrations").run(&pool).await?;

    match args.as_slice() {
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
            "Использование: miropencart-app [set-admin-password|issue-admin-enrollment-code ЛОГИН|media-import ПУТЬ|configure-easytokens МОДЕЛЬ]"
        ),
    }

    let media_root = tokio::fs::canonicalize(&cfg.media_dir).await?;
    let state = AppState::new(pool, cfg.clone())?;
    miropencart_templates::load_assets(&cfg.static_dir)?;

    // Фоновый воркер PostgreSQL SKIP LOCKED: ИИ-переводы блога/чата/ЛС, ИИ-активность, снятие холда
    tokio::spawn(services::ai_service::run_background_worker(state.clone()));
    tokio::spawn(services::public_locales::scheduler(state.clone()));
    tokio::spawn(services::indexnow::run(state.clone()));
    tokio::spawn(services::promotion::run(state.clone()));
    tokio::spawn(services::marketplace_activation::run(state.clone()));
    tokio::spawn(routes::chat_bridge::worker(state.clone()));
    tokio::spawn(services::payout_npd::run(state.clone()));
    tokio::spawn(routes::npd::worker(state.clone()));
    tokio::spawn(routes::payout_statement_sync::worker(state.clone()));
    tokio::spawn(routes::staff_email::deliver_notices(state.clone()));
    tokio::spawn(services::elba::worker::run(state.clone()));
    tokio::spawn(services::seller_integrations::run(state.clone()));
    tokio::spawn(services::russian_ca::run_auto_updater(state.clone()));
    tokio::spawn(services::esignature::run_diadoc_roaming_autopilot(state.clone()));
    tokio::spawn(routes::author_applications::deliver_decisions(state.clone()));
    tokio::spawn(services::video_metadata::run(state.clone()));
    tokio::spawn(services::media::backfill_posters(state.clone()));
    tokio::spawn(services::media::backfill_filmstrips(state.clone()));
    tokio::spawn(services::media::backfill_catalog_variants(state.clone()));
    if let Some(incoming) = std::env::var_os("MEDIA_INCOMING_DIR") {
        tokio::spawn(services::media::run_imports(state.clone(), incoming.into()));
    }

    let (monitor_stop, monitor_writer) = monitor::start(&state).await?;
    let main_router = routes::main_router(state.clone());
    let docs_router = routes::docs_portal::router(state.clone());

    // Host-based диспетчер: docs.miropencart.ru -> портал документации, miropencart.ru -> маркетплейс
    let file_routes = Router::new()
        .merge(Router::new().nest_service("/static", delivery::assets(&cfg.static_dir))
            .layer(middleware::from_fn(delivery::static_cache)))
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

                let on_docs = host.as_ref().zip(st.config.docs_origin.host_str())
                    .is_some_and(|(host, docs)| host.host().eq_ignore_ascii_case(docs));
                use axum::response::IntoResponse;
                let reading = matches!(*req.method(), axum::http::Method::GET | axum::http::Method::HEAD);
                let explicit = i18n::dissect(on_docs, &mut req);
                let path = req.uri().path().to_owned();
                let mut language = req.extensions().get::<i18n::ActiveLang>()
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
                let layout = match routes::presentation::route(&st, on_docs, &path).await {
                    Ok(layout) => layout,
                    Err(error) => return Ok(error.into_response()),
                };
                if reading && matches!(path.as_str(), "/robots.txt" | "/sitemap.xml" | "/indexnow-key.txt" | "/news/rss.xml") {
                    if explicit.is_some() && path == "/news/rss.xml" {
                        return Ok(axum::response::Redirect::permanent("/news/rss.xml").into_response());
                    }
                    return tower::ServiceExt::oneshot(if on_docs { docs_svc } else { main_svc }, req).await;
                }
                let check_customer = reading && !on_docs && !path.starts_with("/api/");
                let customer = if check_customer {
                    match routes::customer::current(&st, req.headers()).await {
                        Ok(customer) => customer,
                        Err(error) => return Ok(error.into_response()),
                    }
                } else { None };
                let signed_in = customer.is_some();
                let mut page = if reading {
                    match i18n::page(&st, on_docs, &path, req.uri().query(), language, signed_in).await {
                        Ok(page) => page,
                        Err(error) => return Ok(error.into_response()),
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
                let secure = if on_docs { st.config.docs_origin.scheme() == "https" }
                    else { st.config.primary_origin.scheme() == "https" };
                let private_locale = reading && !on_docs && (path.starts_with("/auth/") || path == "/account");
                let service = async move {
                    let mut response = tower::ServiceExt::oneshot(if on_docs { docs_svc } else { main_svc }, req).await?;
                    delivery::page_cache(&path, &mut response);
                    if signed_in {
                        response.headers_mut().insert(header::CACHE_CONTROL, header::HeaderValue::from_static("private, no-store"));
                    }
                    if let Some(language) = explicit {
                        i18n::set_preference(&mut response, &language, secure);
                    } else if private_locale {
                        i18n::set_preference(&mut response, "ru", secure);
                    }
                    Ok::<_, std::convert::Infallible>(response)
                };
                let render = routes::presentation::CURRENT.scope(layout, i18n::PAGE.scope(page, service));
                if check_customer {
                    routes::customer::PAGE_CUSTOMER.scope(customer, render).await
                } else {
                    render.await
                }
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
        "Мир OpenCart запущен на http://{addr} (main: {}, docs: {})",
        cfg.primary_origin,
        cfg.docs_origin
    );
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    axum::serve(listener, app).with_graceful_shutdown(async move {
        tokio::select! { _ = terminate.recv() => {}, _ = tokio::signal::ctrl_c() => {} }
    }).await?;
    let _ = monitor_stop.send(());
    monitor_writer.await?;
    Ok(())
}
