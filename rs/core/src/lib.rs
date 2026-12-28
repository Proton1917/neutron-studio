pub mod model;
pub mod transport;

pub mod anthropic;
pub mod chat;
pub mod legacy;
pub mod mcp;
pub mod power;
pub mod pro;
mod provider;
pub mod python;
pub mod recovery;
pub mod responses;
pub mod settings;
/// Term parsing and Markdown excerpts shared with the desktop storage API.
#[path = "../../../native/storage-ops/src/snippet.rs"]
pub mod snippet;
pub mod store;
pub mod web;
pub mod xai;
pub use provider::invoke as invoke_model;
pub use provider::invoke_with_auth;
pub mod attachments;
pub mod engine;
