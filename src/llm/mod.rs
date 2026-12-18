//! OpenAI Chat Completions streaming client.

pub mod openai;
pub mod sse;

pub use openai::{chat, request_body, ChatParams, Delta, LlmError};
