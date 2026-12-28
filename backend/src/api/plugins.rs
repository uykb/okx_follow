use axum::{
    extract::{Extension, Path, State},
    http::HeaderMap,
    routing::{get, put},
    Json, Router,
};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::{
    api::auth::{extract_client_ip, record_audit_log, AuthSession},
    error::AppError,
    models::ResponseEnvelope,
    plugins::PluginView,
    AppState,
};

async fn list_plugins(
    State(state): State<AppState>,
) -> Result<Json<ResponseEnvelope<Vec<PluginView>>>, AppError> {
    Ok(Json(ResponseEnvelope::ok(state.plugins.list_plugins())))
}

#[derive(Debug, Deserialize)]
struct PluginUpdateDTO {
    pub enabled: Option<bool>,
    pub config: Option<Value>,
}

async fn update_plugin(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
    headers: HeaderMap,
    Path(plugin_id): Path<String>,
    Json(payload): Json<PluginUpdateDTO>,
) -> Result<Json<ResponseEnvelope<PluginView>>, AppError> {
    let before = state
        .plugins
        .list_plugins()
        .into_iter()
        .find(|p| p.id == plugin_id)
        .and_then(|p| serde_json::to_value(p).ok());

    let updated = state
        .plugins
        .update_plugin(
            &plugin_id,
            payload.enabled,
            payload.config,
            &session.username,
        )
        .await
        .map_err(|e| {
            if e.contains("not found") {
                AppError::not_found(e)
            } else {
                AppError::bad_request(42200, e)
            }
        })?;

    let after = serde_json::to_value(&updated).ok();
    let ip = extract_client_ip(&headers);
    record_audit_log(
        &state.pool,
        &session.username,
        &session.role,
        Some(&ip),
        "PLUGIN_UPDATE",
        "plugin",
        Some(&plugin_id),
        before,
        after.or_else(|| Some(json!({ "id": plugin_id }))),
        "SUCCESS",
    )
    .await;
    state.r2_backup.trigger_sync();

    Ok(Json(ResponseEnvelope::ok(updated)))
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/plugins", get(list_plugins))
        .route("/plugins/:id", put(update_plugin))
}
