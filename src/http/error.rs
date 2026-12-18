//! One error type for every handler; status codes come from `EMA_*` codes.

use crate::store::StoreError;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;

#[derive(Debug, thiserror::Error)]
pub enum ApiError {
    #[error("{code}: {message}")]
    Coded {
        code: &'static str,
        message: String,
        status: StatusCode,
        retry_after_ms: Option<u64>,
        /// Machine readable sub-reason for clients that must not parse prose
        /// (e.g. login distinguishes a wrong password from throttling).
        reason: Option<&'static str>,
    },
    #[error("not found: {0}")]
    NotFound(String),
    #[error("bad request: {0}")]
    BadRequest(String),
    #[error("forbidden: {0}")]
    Forbidden(String),
    #[error("conflict: {0}")]
    Conflict(String),
    #[error("unauthenticated")]
    Unauthenticated,
    #[error("unknown config key: {key}")]
    UnknownKey {
        key: String,
        candidates: Vec<String>,
    },
}

impl ApiError {
    pub fn new(code: &'static str, message: impl Into<String>, status: StatusCode) -> Self {
        Self::Coded {
            code,
            message: message.into(),
            status,
            retry_after_ms: None,
            reason: None,
        }
    }
    pub fn with_reason(mut self, reason: &'static str) -> Self {
        if let ApiError::Coded { reason: slot, .. } = &mut self {
            *slot = Some(reason);
        }
        self
    }
    pub fn bad(code: &'static str, message: impl Into<String>) -> Self {
        Self::new(code, message, StatusCode::BAD_REQUEST)
    }
    pub fn status(&self) -> StatusCode {
        match self {
            ApiError::Coded { status, .. } => *status,
            ApiError::NotFound(_) => StatusCode::NOT_FOUND,
            ApiError::BadRequest(_) => StatusCode::BAD_REQUEST,
            ApiError::Forbidden(_) => StatusCode::FORBIDDEN,
            ApiError::Conflict(_) => StatusCode::CONFLICT,
            ApiError::Unauthenticated => StatusCode::UNAUTHORIZED,
            ApiError::UnknownKey { .. } => StatusCode::BAD_REQUEST,
        }
    }
    pub fn code(&self) -> &'static str {
        match self {
            ApiError::Coded { code, .. } => code,
            ApiError::NotFound(_) => "EMA_NOT_FOUND",
            ApiError::BadRequest(_) => "EMA_BAD_REQUEST",
            ApiError::Forbidden(_) => "EMA_FORBIDDEN",
            ApiError::Conflict(_) => "EMA_CONFLICT",
            ApiError::Unauthenticated => "EMA_UNAUTHENTICATED",
            ApiError::UnknownKey { .. } => "EMA_CONFIG_UNKNOWN_KEY",
        }
    }
    pub fn with_retry(mut self, ms: u64) -> Self {
        if let ApiError::Coded { retry_after_ms, .. } = &mut self {
            *retry_after_ms = Some(ms);
        }
        self
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status = self.status();
        let code = self.code();
        let message = match &self {
            ApiError::Coded { message, .. } => message.clone(),
            ApiError::NotFound(detail) => {
                if detail.trim().is_empty() {
                    "not found".to_string()
                } else {
                    detail.clone()
                }
            }
            ApiError::UnknownKey { key, .. } => format!("unknown config key: {key}"),
            other => other.to_string(),
        };
        let retry = match &self {
            ApiError::Coded { retry_after_ms, .. } => *retry_after_ms,
            _ => None,
        };
        let reason = match &self {
            ApiError::Coded { reason, .. } => *reason,
            _ => None,
        };
        let mut body = serde_json::json!({"code": code, "message": message});
        if let Some(ms) = retry {
            body["retry_after_ms"] = serde_json::json!(ms);
        }
        if let Some(reason) = reason {
            body["reason"] = serde_json::json!(reason);
        }
        if let ApiError::UnknownKey { candidates, .. } = &self {
            body["candidates"] = serde_json::json!(candidates);
        }
        (status, Json(body)).into_response()
    }
}

impl From<StoreError> for ApiError {
    fn from(e: StoreError) -> Self {
        match e {
            StoreError::NotFound(detail) => ApiError::NotFound(detail),
            StoreError::Conflict(detail) => ApiError::Conflict(detail),
            StoreError::Limit(detail) => ApiError::new(
                "EMA_LIMIT",
                format!("limit exceeded: {detail}"),
                StatusCode::CONFLICT,
            ),
            StoreError::Invalid(detail) | StoreError::Json(detail) => {
                ApiError::BadRequest(detail)
            }
            StoreError::Busy => ApiError::new(
                "EMA_DB_BUSY",
                "the database is busy",
                StatusCode::SERVICE_UNAVAILABLE,
            ),
            _ => ApiError::new(
                "EMA_INTERNAL",
                "internal database error",
                StatusCode::INTERNAL_SERVER_ERROR,
            ),
        }
    }
}

impl From<serde_json::Error> for ApiError {
    fn from(e: serde_json::Error) -> Self {
        ApiError::bad("EMA_BAD_JSON", e.to_string())
    }
}
