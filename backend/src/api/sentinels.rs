use std::str::FromStr;

use axum::{
    extract::{Extension, Path, Query, State},
    routing::{delete, get},
    Json, Router,
};
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::{
    api::auth::AuthSession,
    error::AppError,
    models::ResponseEnvelope,
    services::sentinels::{FundingRadarSnapshot, PriceAlertRow},
    AppState,
};

#[derive(Deserialize, Default)]
struct ListPriceAlertsQuery {
    pub symbol: Option<String>,
    #[serde(default, deserialize_with = "crate::api::deserialize_flexible_bool")]
    pub include_triggered: bool,
}

async fn list_price_alerts(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
    Query(q): Query<ListPriceAlertsQuery>,
) -> Result<Json<ResponseEnvelope<Vec<PriceAlertRow>>>, AppError> {
    let items = state
        .sentinels
        .list_user_price_alerts(&session.user_id, q.symbol.as_deref(), q.include_triggered)
        .await?;
    Ok(Json(ResponseEnvelope::ok(items)))
}

#[derive(Deserialize)]
struct CreatePriceAlertDTO {
    pub symbol: String,
    pub condition: String,
    pub target_price: Value,
    #[serde(default)]
    pub note: String,
}

async fn create_price_alert(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
    Json(payload): Json<CreatePriceAlertDTO>,
) -> Result<Json<ResponseEnvelope<PriceAlertRow>>, AppError> {
    let px_str = match &payload.target_price {
        Value::String(s) => s.trim().to_string(),
        Value::Number(n) => n.to_string(),
        _ => return Err(AppError::bad_request(42200, "target_price 格式错误")),
    };
    let price = Decimal::from_str(&px_str)
        .map_err(|_| AppError::bad_request(42200, "target_price 格式错误"))?;
    let row = state
        .sentinels
        .create_user_price_alert(
            &session.user_id,
            &payload.symbol,
            &payload.condition,
            price,
            &payload.note,
        )
        .await?;
    Ok(Json(ResponseEnvelope::ok(row)))
}

async fn delete_price_alert(
    State(state): State<AppState>,
    Extension(session): Extension<AuthSession>,
    Path(id): Path<i64>,
) -> Result<Json<ResponseEnvelope<Value>>, AppError> {
    let deleted = state
        .sentinels
        .delete_user_price_alert(&session.user_id, id)
        .await?;
    if !deleted {
        return Err(AppError::not_found("价格警报不存在"));
    }
    Ok(Json(ResponseEnvelope::ok(json!({ "deleted": true, "id": id }))))
}

#[derive(Deserialize)]
struct FundingRatesQuery {
    #[serde(default = "default_funding_limit")]
    pub limit: usize,
    pub threshold_pct: Option<f64>,
    #[serde(default, deserialize_with = "crate::api::deserialize_flexible_bool")]
    pub force: bool,
}

fn default_funding_limit() -> usize {
    20
}

async fn get_funding_rates(
    State(state): State<AppState>,
    Query(q): Query<FundingRatesQuery>,
) -> Result<Json<ResponseEnvelope<FundingRadarSnapshot>>, AppError> {
    let snap = state
        .sentinels
        .fetch_funding_rates(q.limit, q.threshold_pct, q.force)
        .await?;
    Ok(Json(ResponseEnvelope::ok(snap)))
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/price-alerts", get(list_price_alerts).post(create_price_alert))
        .route("/price-alerts/:id", delete(delete_price_alert))
        .route("/funding-rates", get(get_funding_rates))
}
