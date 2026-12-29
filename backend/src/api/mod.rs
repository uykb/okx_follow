pub mod admin;
pub mod analytics;
pub mod auth;
pub mod copytrade;
pub mod martin;
pub mod me;
pub mod notifications;
pub mod plugins;
pub mod positions;
pub mod sentinels;
pub mod system;
pub mod traders;
pub mod webhooks;

use std::{net::Ipv4Addr, sync::Arc, time::Duration};

use axum::{
    extract::{Query, State},
    http::{header, HeaderMap, HeaderName, HeaderValue, Method},
    middleware,
    routing::get,
    Json, Router,
};
use chrono::Utc;
use serde::Deserialize;
use serde_json::{json, Value};
use tower_http::{
    compression::{
        predicate::{DefaultPredicate, NotForContentType, Predicate},
        CompressionLayer,
    },
    cors::{AllowOrigin, CorsLayer},
    trace::TraceLayer,
};

use crate::{config_store::ConfigStore, AppState};

async fn root_status(State(state): State<AppState>) -> Json<Value> {
    let cfg = state.config.snapshot();
    Json(json!({
        "code": 0,
        "status": "ok",
        "service": cfg.app_name,
        "env": cfg.app_env,
        "api_version": "1",
        "boot_mode": state.config.boot_mode(),
    }))
}

pub fn deserialize_flexible_bool<'de, D>(deserializer: D) -> Result<bool, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw = String::deserialize(deserializer)?;
    match raw.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Ok(true),
        "0" | "false" | "no" | "off" | "" => Ok(false),
        other => Err(serde::de::Error::custom(format!(
            "invalid boolean query value '{other}'"
        ))),
    }
}

#[derive(Deserialize, Default)]
struct HealthQuery {
    #[serde(default, deserialize_with = "deserialize_flexible_bool")]
    refresh_ip: bool,
}

pub async fn resolve_server_public_ip(state: &AppState, force_refresh: bool) -> Option<String> {
    let now_ts = Utc::now().timestamp();
    {
        let guard = state.public_ip_cache.read().await;
        if let Some(ref ip) = guard.1 {
            let age = now_ts - guard.0;
            if (!force_refresh && age < 300) || (force_refresh && age < 15) {
                return Some(ip.clone());
            }
        }
    }

    let mut resolved: Option<String> = None;
    for endpoint in [
        "https://api.ipify.org",
        "https://ipv4.icanhazip.com",
        "https://ifconfig.me/ip",
    ] {
        if let Ok(resp) = state
            .http_client
            .get(endpoint)
            .timeout(Duration::from_millis(2500))
            .send()
            .await
        {
            if resp.status().is_success() {
                if let Ok(text) = resp.text().await {
                    let trimmed = text.trim();
                    if trimmed.parse::<Ipv4Addr>().is_ok() {
                        resolved = Some(trimmed.to_string());
                        break;
                    }
                }
            }
        }
    }

    if let Some(ref ip) = resolved {
        let mut guard = state.public_ip_cache.write().await;
        *guard = (now_ts, Some(ip.clone()));
    } else {
        let guard = state.public_ip_cache.read().await;
        if guard.1.is_some() {
            return guard.1.clone();
        }
    }

    resolved
}

async fn health_check(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<HealthQuery>,
) -> Json<Value> {
    let cfg = state.config.snapshot();
    let boot_mode = state.config.boot_mode();
    let pairing_window = state.config.active_pairing_window();
    let pairing_open = pairing_window.is_some();
    let pairing_expires_at = pairing_window
        .as_ref()
        .and_then(|w| w.expires_at.map(|dt| dt.to_rfc3339()));
    let release = system::effective_app_release_from_settings(&cfg);
    let server_version = env!("CARGO_PKG_VERSION");

    let session = auth::lookup_valid_session(&state.pool, &headers).await;
    let is_owner = session.as_ref().map(|s| s.is_owner()).unwrap_or(false);

    if !is_owner {
        if session.is_some() {
            let public_ip = if q.refresh_ip {
                resolve_server_public_ip(&state, true).await
            } else {
                state.public_ip_cache.read().await.1.clone()
            };
            return Json(json!({
                "code": 0,
                "msg": "success",
                "status": "ok",
                "boot_mode": boot_mode,
                "pairing_open": pairing_open,
                "pairing_expires_at": pairing_expires_at,
                "server_version": server_version,
                "public_ip": public_ip,
                "min_app_version": release.min_app_version,
                "latest_app_version": release.latest_app_version,
                "release_url": release.release_url,
                "data": {
                    "status": "ok",
                    "boot_mode": boot_mode,
                    "pairing_open": pairing_open,
                    "pairing_expires_at": pairing_expires_at,
                    "server_version": server_version,
                    "public_ip": public_ip,
                    "min_app_version": release.min_app_version,
                    "latest_app_version": release.latest_app_version,
                    "release_url": release.release_url,
                },
            }));
        }
        return Json(json!({
            "code": 0,
            "msg": "success",
            "status": "ok",
            "boot_mode": boot_mode,
            "pairing_open": pairing_open,
            "pairing_expires_at": pairing_expires_at,
            "server_version": server_version,
            "min_app_version": release.min_app_version,
            "latest_app_version": release.latest_app_version,
            "release_url": release.release_url,
            "data": {
                "status": "ok",
                "boot_mode": boot_mode,
                "pairing_open": pairing_open,
                "pairing_expires_at": pairing_expires_at,
                "server_version": server_version,
                "min_app_version": release.min_app_version,
                "latest_app_version": release.latest_app_version,
                "release_url": release.release_url,
            },
        }));
    }

    let has_trusted_device = state.config.trusted_device().is_some();
    let pairing_mode_env_active = state.config.pairing_mode_env_active();
    let r2_status = state.r2_backup.status().await;
    let public_ip = if q.refresh_ip {
        resolve_server_public_ip(&state, true).await
    } else {
        state.public_ip_cache.read().await.1.clone()
    };
    let capabilities = json!({
        "r2_enabled": cfg.r2_enabled(),
        "copytrade_enabled": cfg.binance_copy_trade_enabled,
    });
    Json(json!({
        "code": 0,
        "msg": "success",
        "status": "ok",
        "boot_mode": boot_mode,
        "pairing_open": pairing_open,
        "pairing_expires_at": pairing_expires_at,
        "has_trusted_device": has_trusted_device,
        "pairing_mode_env_active": pairing_mode_env_active,
        "server_version": server_version,
        "public_ip": public_ip,
        "min_app_version": release.min_app_version,
        "latest_app_version": release.latest_app_version,
        "release_url": release.release_url,
        "data": {
            "status": "ok",
            "boot_mode": boot_mode,
            "pairing_open": pairing_open,
            "pairing_expires_at": pairing_expires_at,
            "has_trusted_device": has_trusted_device,
            "pairing_mode_env_active": pairing_mode_env_active,
            "app": cfg.app_name,
            "env": cfg.app_env,
            "api_version": "1",
            "server_version": server_version,
            "public_ip": public_ip,
            "min_app_version": release.min_app_version,
            "latest_app_version": release.latest_app_version,
            "release_url": release.release_url,
            "capabilities": capabilities,
            "r2_backup": r2_status,
        },
        "app": cfg.app_name,
        "env": cfg.app_env,
    }))
}

fn build_cors_layer(config: Arc<ConfigStore>) -> CorsLayer {
    let allow_headers = [
        header::CONTENT_TYPE,
        header::AUTHORIZATION,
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

    CorsLayer::new()
        .allow_origin(AllowOrigin::predicate(move |origin: &HeaderValue, _parts| {
            let Ok(origin_str) = origin.to_str() else {
                return false;
            };
            let cfg = config.snapshot();
            if !cfg.allowed_origins.is_empty() {
                cfg.allowed_origins
                    .iter()
                    .any(|allowed| allowed == "*" || allowed.eq_ignore_ascii_case(origin_str))
            } else if cfg.app_env.eq_ignore_ascii_case("development") {
                true
            } else {
                origin_str.eq_ignore_ascii_case("https://localhost")
                    || origin_str.eq_ignore_ascii_case("capacitor://localhost")
            }
        }))
        .allow_methods(allow_methods)
        .allow_headers(allow_headers)
}

fn app_compression_layer() -> CompressionLayer<impl tower_http::compression::Predicate> {
    CompressionLayer::new().compress_when(
        DefaultPredicate::new()
            .and(NotForContentType::const_new("text/event-stream"))
            .and(NotForContentType::const_new(
                "application/vnd.android.package-archive",
            )),
    )
}

pub fn build_router(state: AppState) -> Router {
    let cors = build_cors_layer(state.config.clone());
    let compression = app_compression_layer();
    let owner_v1 = Router::new()
        .merge(system::owner_router())
        .merge(plugins::owner_router())
        .merge(admin::router())
        .merge(martin::router())
        .route_layer(middleware::from_fn(auth::require_owner));

    let protected_v1 = Router::new()
        .merge(traders::router())
        .merge(positions::router())
        .merge(notifications::router())
        .merge(copytrade::router())
        .merge(system::user_router())
        .merge(me::router())
        .merge(owner_v1)
        .merge(plugins::router())
        .merge(analytics::router())
        .merge(sentinels::router())
        .merge(auth::device_router())
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            auth::require_auth,
        ));

    Router::new()
        .route("/", get(root_status))
        .route("/health", get(health_check))
        .nest("/api/auth", auth::router())
        .nest("/api/v1", webhooks::public_router().merge(protected_v1))
        .layer(compression)
        .layer(cors)
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}

#[cfg(test)]
mod tests {
    use super::app_compression_layer;
    use axum::{
        body::Body,
        http::{header, Request, StatusCode},
        response::Response,
        routing::get,
        Router,
    };
    use tower::ServiceExt;

    #[tokio::test]
    async fn apk_response_skips_gzip_and_preserves_content_length() {
        let payload = vec![b'A'; 4096];
        let expected_len = payload.len().to_string();
        let app = Router::new()
            .route(
                "/test.apk",
                get({
                    let payload = payload.clone();
                    move || async move {
                        Response::builder()
                            .status(StatusCode::OK)
                            .header(header::CONTENT_TYPE, "application/vnd.android.package-archive")
                            .header(header::CONTENT_LENGTH, payload.len())
                            .body(Body::from(payload))
                            .unwrap()
                    }
                }),
            )
            .layer(app_compression_layer());

        let req = Request::builder()
            .uri("/test.apk")
            .header(header::ACCEPT_ENCODING, "gzip")
            .body(Body::empty())
            .unwrap();
        let res = app.oneshot(req).await.unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        assert!(res.headers().get(header::CONTENT_ENCODING).is_none());
        assert_eq!(
            res.headers()
                .get(header::CONTENT_LENGTH)
                .and_then(|v| v.to_str().ok()),
            Some(expected_len.as_str())
        );
    }
}
