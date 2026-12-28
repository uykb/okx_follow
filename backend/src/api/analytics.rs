use axum::{
    extract::{Query, State},
    routing::get,
    Json, Router,
};
use serde::Deserialize;

use crate::{
    error::AppError,
    models::ResponseEnvelope,
    services::analytics::{compute_analytics_overview, compute_trader_scores, AnalyticsOverview, TraderScoreCard},
    AppState,
};

#[derive(Deserialize, Default)]
struct AnalyticsQuery {
    days: Option<i64>,
}

async fn get_overview(
    State(state): State<AppState>,
    Query(q): Query<AnalyticsQuery>,
) -> Result<Json<ResponseEnvelope<AnalyticsOverview>>, AppError> {
    let days = q.days.unwrap_or(30).clamp(1, 365);
    let data = compute_analytics_overview(&state.pool, &state.metrics, days).await;
    Ok(Json(ResponseEnvelope::ok(data)))
}

async fn get_trader_scores(
    State(state): State<AppState>,
    Query(q): Query<AnalyticsQuery>,
) -> Result<Json<ResponseEnvelope<Vec<TraderScoreCard>>>, AppError> {
    let days = q.days.unwrap_or(30).clamp(1, 365);
    let data = compute_trader_scores(&state.pool, days).await;
    Ok(Json(ResponseEnvelope::ok(data)))
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/analytics/overview", get(get_overview))
        .route("/analytics/traders", get(get_trader_scores))
}
