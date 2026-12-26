pub mod auth;
pub mod copytrade;
pub mod martin;
pub mod notifications;
pub mod positions;
pub mod system;
pub mod traders;

use axum::{
    extract::State,
    http::{header, HeaderName, HeaderValue, Method},
    middleware,
    routing::get,
    Json, Router,
};
use serde_json::{json, Value};
use tower_http::{
    compression::{
        predicate::{DefaultPredicate, NotForContentType, Predicate},
        CompressionLayer,
    },
    cors::{AllowOrigin, CorsLayer},
    trace::TraceLayer,
};

use crate::{config::Settings, AppState};

async fn root_status(State(state): State<AppState>) -> Json<Value> {
    Json(json!({
        "code": 0,
        "status": "ok",
        "service": state.settings.app_name,
        "env": state.settings.app_env,
        "api_version": "1",
    }))
}

async fn health_check(State(state): State<AppState>) -> Json<Value> {
    let r2_status = state.r2_backup.status().await;
    let release = system::load_effective_app_release(&state.pool, &state.settings).await;
    let server_version = env!("CARGO_PKG_VERSION");
    let capabilities = json!({
        "telegram_configured": state.notifier.is_configured(),
        "r2_enabled": state.settings.r2_enabled(),
        "copytrade_enabled": state.settings.binance_copy_trade_enabled,
    });
    Json(json!({
        "code": 0,
        "msg": "success",
        "status": "ok",
        "server_version": server_version,
        "min_app_version": release.min_app_version,
        "latest_app_version": release.latest_app_version,
        "release_url": release.release_url,
        "data": {
            "status": "ok",
            "app": state.settings.app_name,
            "env": state.settings.app_env,
            "api_version": "1",
            "server_version": server_version,
            "min_app_version": release.min_app_version,
            "latest_app_version": release.latest_app_version,
            "release_url": release.release_url,
            "capabilities": capabilities,
            "r2_backup": r2_status,
        },
        "app": state.settings.app_name,
        "env": state.settings.app_env,
    }))
}

fn build_cors_layer(settings: &Settings) -> CorsLayer {
    let allow_headers = [
        header::CONTENT_TYPE,
        header::AUTHORIZATION,
        header::COOKIE,
        header::ACCEPT,
        header::CACHE_CONTROL,
        HeaderName::from_static("last-event-id"),
        HeaderName::from_static("if-none-match"),
        HeaderName::from_static("x-app-version"),
        HeaderName::from_static("x-device-id"),
        HeaderName::from_static("x-device-name"),
        HeaderName::from_static("x-app-platform"),
    ];
    let allow_methods = [
        Method::GET,
        Method::POST,
        Method::PUT,
        Method::PATCH,
        Method::DELETE,
        Method::OPTIONS,
    ];

    let origins: Vec<HeaderValue> = settings
        .allowed_origins
        .iter()
        .filter_map(|o| HeaderValue::from_str(o).ok())
        .collect();

    if !origins.is_empty() {
        CorsLayer::new()
            .allow_origin(AllowOrigin::list(origins))
            .allow_credentials(true)
            .allow_methods(allow_methods)
            .allow_headers(allow_headers)
    } else if settings.app_env.eq_ignore_ascii_case("development") {
        CorsLayer::very_permissive()
    } else {
        let cap_origins = [
            HeaderValue::from_static("https://localhost"),
            HeaderValue::from_static("capacitor://localhost"),
        ];
        CorsLayer::new()
            .allow_origin(AllowOrigin::list(cap_origins))
            .allow_credentials(true)
            .allow_methods(allow_methods)
            .allow_headers(allow_headers)
    }
}

pub fn build_router(state: AppState) -> Router {
    let cors = build_cors_layer(&state.settings);
    let compression = CompressionLayer::new().compress_when(
        DefaultPredicate::new().and(NotForContentType::const_new("text/event-stream")),
    );
    let protected_v1 = Router::new()
        .merge(traders::router())
        .merge(positions::router())
        .merge(notifications::router())
        .merge(copytrade::router())
        .merge(martin::router())
        .merge(system::router())
        .merge(auth::audit_router())
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            auth::require_auth,
        ));

    Router::new()
        .route("/", get(root_status))
        .route("/health", get(health_check))
        .nest("/api/auth", auth::router())
        .nest("/api/v1", protected_v1)
        .layer(compression)
        .layer(cors)
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}
