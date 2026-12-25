//! The local model server: the models there are (`models.rs`), the `/proc` gate, starting, stopping and switching it,
//! sharing it between kestrels, and a loopback HTTP/1.1 client for chat requests.

mod confidence;
#[cfg(test)]
mod fakes;
mod gate;
mod http;
mod keep;
mod launch;
mod models;
mod models_file;
mod parse;
pub mod progress;
mod running;
mod sampling;
mod sharing;
mod stop;
mod strata_cfg;
mod stream;
mod switch;
#[cfg(test)]
pub(crate) mod testutil;

pub use gate::{verify_port, verify_port_for};
pub use http::{chat_body_msgs, msg};
#[cfg(test)]
pub use http::{decode_chunked, decode_chunked_bytes};
pub use keep::{keep_time, keeper};
pub use launch::{battery_note, by_hand, qwen_dir};
pub use models::{default_model, find_model, models, skipped_models, Model, Start};
#[cfg(test)]
pub use parse::ToolAcc;
pub use parse::{StreamEvent, ToolCall};
pub use sampling::chat_sampling;
pub use sharing::EngineUse;
#[cfg(test)]
pub use stream::STREAM_MAX_SECS;
pub use switch::SwitchFailed;
pub use stream::{chat_completions, chat_stream, chat_stream_full};
pub use stream::chat_stream_within;

/// For kestrel's other settings file.
pub(crate) mod toml {
    pub(crate) use super::models_file::{is_end, parse_value, Value};
}

pub const DEFAULT_PORT: u16 = 8095;
pub const DEFAULT_MODEL: &str = "qwen4-35b-a3b-ud-iq3_xxs";
