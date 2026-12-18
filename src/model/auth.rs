//! Auth DTOs and the `EMA_*` error codes.

use serde::{Deserialize, Serialize};

pub const COOKIE_NAME: &str = "ema_session";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AuthSessionInfo {
    pub required: bool,
    pub authenticated: bool,
    pub expires_at: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LoginRequest {
    pub password: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LoginResponse {
    pub ok: bool,
    pub expires_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoginBlacklistEntry {
    pub ip: String,
    pub failures: u32,
    pub created_at: i64,
    pub last_attempt_at: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApiErrorBody {
    pub code: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_after_ms: Option<u64>,
}

pub mod codes {
    pub const UNAUTHENTICATED: &str = "EMA_UNAUTHENTICATED";
    pub const AUTH_FAILED: &str = "EMA_AUTH_FAILED";
    pub const IP_BLOCKED: &str = "EMA_IP_BLOCKED";
    pub const BAD_REQUEST: &str = "EMA_BAD_REQUEST";
    pub const NOT_FOUND: &str = "EMA_NOT_FOUND";
    pub const FORBIDDEN: &str = "EMA_FORBIDDEN";
    pub const CONFLICT: &str = "EMA_CONFLICT";
    pub const RUN_IN_PROGRESS: &str = "EMA_RUN_IN_PROGRESS";
    pub const NO_RUN: &str = "EMA_NO_RUN";
    pub const PAYLOAD_TOO_LARGE: &str = "EMA_PAYLOAD_TOO_LARGE";
    pub const UNSUPPORTED: &str = "EMA_UNSUPPORTED";
    pub const INTERNAL: &str = "EMA_INTERNAL";
    pub const CONFIG_INVALID: &str = "EMA_CONFIG_INVALID";
    pub const LLM_ERROR: &str = "EMA_LLM_ERROR";
    pub const RATE_LIMITED: &str = "EMA_RATE_LIMITED";
    pub const CROSS_ORIGIN: &str = "EMA_CROSS_ORIGIN";
    pub const PATH_DENIED: &str = "EMA_PATH_DENIED";
    pub const LIMIT: &str = "EMA_LIMIT";
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_body_serializes() {
        let b = ApiErrorBody {
            code: codes::NOT_FOUND.into(),
            message: "gone".into(),
            retry_after_ms: None,
        };
        assert_eq!(
            serde_json::to_string(&b).unwrap(),
            r#"{"code":"EMA_NOT_FOUND","message":"gone"}"#
        );
    }
}
