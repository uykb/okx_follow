use axum::{
    extract::{Extension, Path, State},
    http::HeaderMap,
    routing::{get, post, put},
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
    Extension(session): Extension<AuthSession>,
) -> Result<Json<ResponseEnvelope<Vec<PluginView>>>, AppError> {
    if session.is_owner() {
        Ok(Json(ResponseEnvelope::ok(state.plugins.list_plugins())))
    } else {
        Ok(Json(ResponseEnvelope::ok(
            state.plugins.list_user_plugins(&session.user_id).await,
        )))
    }
}

async fn list_platform_plugins(
    State(state): State<AppState>,
) -> Result<Json<ResponseEnvelope<Vec<PluginView>>>, AppError> {
    Ok(Json(ResponseEnvelope::ok(
        state.plugins.list_plugins_by_scope("platform"),
    )))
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
    let scope = crate::plugins::plugin_scope(&plugin_id);
    if !session.is_owner() && crate::plugins::is_owner_only_plugin(&plugin_id) {
        return Err(AppError::forbidden("该模块仅限主管理员使用"));
    }

    let before = state
        .plugins
        .list_plugins()
        .into_iter()
        .find(|p| p.id == plugin_id)
        .and_then(|p| serde_json::to_value(p).ok());

    let updated = if session.is_owner() {
        state
            .plugins
            .update_plugin(
                &plugin_id,
                payload.enabled,
                payload.config,
                &session.username,
            )
            .await
    } else {
        state
            .plugins
            .update_user_plugin(
                &session.user_id,
                &plugin_id,
                payload.enabled,
                payload.config,
                state.config.master_key().as_deref(),
                &session.username,
            )
            .await
    }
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
    if session.is_owner() && scope == "platform" {
        state.emit_state_delta("plugins", "updated", None);
    } else {
        state.user_runtimes.invalidate_user(&session.user_id).await;
        state.emit_user_state_delta(&session.user_id, "plugins", "updated", None);
    }

    Ok(Json(ResponseEnvelope::ok(updated)))
}

async fn update_platform_plugin(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
    headers: HeaderMap,
    Path(plugin_id): Path<String>,
    Json(payload): Json<PluginUpdateDTO>,
) -> Result<Json<ResponseEnvelope<PluginView>>, AppError> {
    if crate::plugins::plugin_scope(&plugin_id) != "platform" {
        return Err(AppError::bad_request(
            42200,
            "该插件属于用户级作用域，请使用 /api/v1/me/plugins/:id",
        ));
    }
    update_plugin(
        State(state),
        Extension(session),
        headers,
        Path(plugin_id),
        Json(payload),
    )
    .await
}

async fn list_execution_venues(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    let router = if session.is_owner() {
        state.execution_router.clone()
    } else {
        state
            .user_runtimes
            .get_or_build_execution_router(&session.user_id)
            .await
            .unwrap_or_else(|| state.execution_router.clone())
    };
    Ok(Json(ResponseEnvelope::ok(router.list_venues().await)))
}

#[derive(Debug, Deserialize)]
struct RoutePreviewDTO {
    pub symbol: String,
    #[serde(default = "default_source_exchange")]
    pub source_exchange: String,
    #[serde(default = "default_pos_side")]
    pub pos_side: String,
}

fn default_source_exchange() -> String {
    "okx".to_string()
}

fn default_pos_side() -> String {
    "long".to_string()
}

async fn preview_execution_route(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
    Json(payload): Json<RoutePreviewDTO>,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    let router = if session.is_owner() {
        state.execution_router.clone()
    } else {
        state
            .user_runtimes
            .get_or_build_execution_router(&session.user_id)
            .await
            .unwrap_or_else(|| state.execution_router.clone())
    };
    let venue_id = router
        .resolve_venue_id(&payload.symbol, &payload.source_exchange)
        .await;
    let position_side = if venue_id == crate::services::execution_router::VENUE_BINANCE_FUTURES {
        router
            .resolve_binance_position_side(&payload.pos_side)
            .await
    } else if payload.pos_side.eq_ignore_ascii_case("short") {
        "SHORT"
    } else {
        "LONG"
    };
    Ok(Json(ResponseEnvelope::ok(json!({
        "symbol": payload.symbol.trim().to_uppercase(),
        "source_exchange": payload.source_exchange.trim().to_ascii_lowercase(),
        "venue_id": venue_id,
        "position_side": position_side,
    }))))
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/plugins", get(list_plugins))
        .route("/plugins/:id", put(update_plugin))
        .route("/execution/venues", get(list_execution_venues))
        .route("/execution/route-preview", post(preview_execution_route))
}

pub fn owner_router() -> Router<AppState> {
    Router::new()
        .route("/system/plugins", get(list_platform_plugins))
        .route("/system/plugins/:id", put(update_platform_plugin))
}
