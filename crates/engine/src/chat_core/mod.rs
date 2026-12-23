//! Jalur chat — port `open-sse/handlers/chatCore/`.
//!
//! [`handle_chat_core`] adalah satu-satunya pintu masuk: `/v1/chat/completions`, `/v1/messages`,
//! dan `/v1/responses` semuanya lewat sini.

mod endpoint;
mod format;
pub mod non_streaming;
pub mod request_detail;
pub mod response_translate;
mod run;
pub mod sse_to_json;

pub use crate::stream::usage::canonicalize_usage;
pub use format::{detect_format, get_target_format, resolve_transport};
pub use request_detail::extract_usage_from_response;
pub use run::{
    error_body, handle_chat_core, ChatConnection, ChatError, ChatReply, ChatRequest, ChatStream, StreamEnd,
};
