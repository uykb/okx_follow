use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde_json::{json, Value};

#[derive(Debug, thiserror::Error)]
pub enum AppError {
    #[error("{message}")]
    Business {
        code: i32,
        status: StatusCode,
        message: String,
        data: Value,
    },

    #[error("Database error: {0}")]
    Database(#[from] sqlx::Error),

    #[error("HTTP request error: {0}")]
    Http(#[from] reqwest::Error),

    #[error("Internal error: {0}")]
    Internal(String),
}

impl AppError {
    pub fn bad_request(code: i32, message: impl Into<String>) -> Self {
        Self::Business {
            code,
            status: StatusCode::BAD_REQUEST,
            message: message.into(),
            data: json!({}),
        }
    }

    pub fn unauthorized(code: i32, message: impl Into<String>) -> Self {
        Self::Business {
            code,
            status: StatusCode::UNAUTHORIZED,
            message: message.into(),
            data: json!({}),
        }
    }

    pub fn forbidden(message: impl Into<String>) -> Self {
        Self::Business {
            code: 40301,
            status: StatusCode::FORBIDDEN,
            message: message.into(),
            data: json!({}),
        }
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self::Business {
            code: 40401,
            status: StatusCode::NOT_FOUND,
            message: message.into(),
            data: json!({}),
        }
    }

    pub fn conflict(message: impl Into<String>) -> Self {
        Self::Business {
            code: 40901,
            status: StatusCode::CONFLICT,
            message: message.into(),
            data: json!({}),
        }
    }

    pub fn rate_limit(message: impl Into<String>) -> Self {
        Self::Business {
            code: 42901,
            status: StatusCode::TOO_MANY_REQUESTS,
            message: message.into(),
            data: json!({}),
        }
    }

    pub fn upstream(status_code: i32, detail: impl Into<String>) -> Self {
        Self::Business {
            code: status_code,
            status: StatusCode::BAD_GATEWAY,
            message: detail.into(),
            data: json!({ "status_code": status_code }),
        }
    }
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        match self {
            AppError::Business {
                code,
                status,
                message,
                data,
            } => (
                status,
                Json(json!({
                    "code": code,
                    "msg": message,
                    "data": data,
                })),
            )
                .into_response(),
            AppError::Database(err) => {
                tracing::error!(error = %err, "Database error");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({
                        "code": 50000,
                        "msg": "Database error",
                        "data": {},
                    })),
                )
                    .into_response()
            }
            AppError::Http(err) => {
                tracing::error!(error = %err, "Upstream HTTP error");
                (
                    StatusCode::BAD_GATEWAY,
                    Json(json!({
                        "code": 50200,
                        "msg": format!("Upstream request error: {}", err),
                        "data": {},
                    })),
                )
                    .into_response()
            }
            AppError::Internal(msg) => {
                tracing::error!(error = %msg, "Internal error");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({
                        "code": 50000,
                        "msg": msg,
                        "data": {},
                    })),
                )
                    .into_response()
            }
        }
    }
}
