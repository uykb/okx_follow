pub mod auth;
pub mod copytrade;
pub mod martin;
pub mod notifications;
pub mod positions;
pub mod traders;

use axum::{
    extract::State,
    http::{header, HeaderValue, Method},
    middleware,
    routing::get,
    Json, Router,
};
use serde_json::{json, Value};
use tower_http::{
    cors::{AllowOrigin, CorsLayer},
    trace::TraceLayer,
};

use crate::{config::Settings, AppState};

async fn health_check(State(state): State<AppState>) -> Json<Value> {
    let r2_status = state.r2_backup.status().await;
    Json(json!({
        "code": 0,
        "msg": "success",
        "status": "ok",
        "data": {
            "status": "ok",
            "app": state.settings.app_name,
            "env": state.settings.app_env,
            "r2_backup": r2_status,
        },
        "app": state.settings.app_name,
        "env": state.settings.app_env,
    }))
}

fn build_cors_layer(settings: &Settings) -> CorsLayer {
    let origins: Vec<HeaderValue> = settings
        .allowed_origins
        .iter()
        .filter_map(|o| HeaderValue::from_str(o).ok())
        .collect();

    if !origins.is_empty() {
        CorsLayer::new()
            .allow_origin(AllowOrigin::list(origins))
            .allow_credentials(true)
            .allow_methods([
                Method::GET,
                Method::POST,
                Method::PUT,
                Method::PATCH,
                Method::DELETE,
                Method::OPTIONS,
            ])
            .allow_headers([header::CONTENT_TYPE, header::AUTHORIZATION, header::COOKIE])
    } else if settings.app_env.eq_ignore_ascii_case("development") {
        CorsLayer::very_permissive()
    } else {
        CorsLayer::new()
    }
}

pub fn build_router(state: AppState) -> Router {
    let cors = build_cors_layer(&state.settings);
    let protected_v1 = Router::new()
        .merge(traders::router())
        .merge(positions::router())
        .merge(notifications::router())
        .merge(copytrade::router())
        .merge(martin::router())
        .merge(auth::audit_router())
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            auth::require_auth,
        ));

    Router::new()
        .route("/health", get(health_check))
        .nest("/api/auth", auth::router())
        .nest("/api/v1", protected_v1)
        .layer(cors)
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}
