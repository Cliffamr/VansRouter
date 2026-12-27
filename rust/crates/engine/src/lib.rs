//! The chat path of the gateway: everything between a parsed request and the
//! bytes sent back. Port of `open-sse/{handlers,services,utils}`.

pub mod catalog;
pub mod error;
pub mod fallback;
pub mod guard;
pub mod nonstream;
pub mod stream;
pub mod usage;
