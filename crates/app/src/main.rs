mod config;
mod error;
mod i18n;
mod routes;
mod services;
mod state;

use axum::{
    Router,
    extract::{Request, State},
    http::{header, uri::Authority},
    middleware,
};
use sqlx::postgres::PgPoolOptions;
use std::net::SocketAddr;
use tower_http::{compression::CompressionLayer, services::ServeDir, trace::TraceLayer};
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

    let cfg = AppConfig::from_env()?;

    let pool = PgPoolOptions::new()
        .max_connections(24)
        .connect(&cfg.database_url)
        .await?;

    // Накатываем миграции PostgreSQL 19 при старте
    sqlx::migrate!("../../migrations").run(&pool).await?;

    let args: Vec<_> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [] => {}
        [command, username] if command == "set-admin-password" => {
            services::auth::set_admin_password(&pool, username).await?;
            println!("Пароль обновлён для {username}");
            return Ok(());
        }
        _ => anyhow::bail!("Использование: miropencart-app [set-admin-password ЛОГИН]"),
    }

    let state = AppState::new(pool, cfg.clone())?;

    // Фоновый воркер PostgreSQL SKIP LOCKED: ИИ-переводы блога/чата/ЛС, ИИ-активность, снятие холда
    tokio::spawn(services::ai_service::run_background_worker(state.clone()));

    let main_router = routes::main_router(state.clone());
    let docs_router = routes::docs_portal::router(state.clone());

    // Host-based диспетчер: docs.miropencart.ru -> портал документации, miropencart.ru -> маркетплейс
    let app = Router::new()
        .nest_service("/static", ServeDir::new(&cfg.static_dir))
        .fallback(move |State(st): State<AppState>, req: Request| {
            let main_svc = main_router.clone();
            let docs_svc = docs_router.clone();
            async move {
                let host = req
                    .headers()
                    .get(header::HOST)
                    .and_then(|v| v.to_str().ok())
                    .and_then(|value| value.parse::<Authority>().ok());

                if let Some(host) = host
                    && let Some(docs_host) = st.config.docs_origin.host_str()
                    && host.host().eq_ignore_ascii_case(docs_host)
                {
                    tower::ServiceExt::oneshot(docs_svc, req).await
                } else {
                    tower::ServiceExt::oneshot(main_svc, req).await
                }
            }
        })
        .layer(middleware::from_fn_with_state(
            state.clone(),
            i18n::detect_language_middleware,
        ))
        .layer(CompressionLayer::new())
        .layer(TraceLayer::new_for_http())
        .with_state(state);

    let addr: SocketAddr = format!("{}:{}", cfg.app_host, cfg.app_port).parse()?;
    let listener = tokio::net::TcpListener::bind(addr).await?;
    tracing::info!(
        "Мир OpenCart запущен на http://{addr} (main: {}, docs: {})",
        cfg.primary_origin,
        cfg.docs_origin
    );
    axum::serve(listener, app).await?;
    Ok(())
}
