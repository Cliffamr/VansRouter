//! Shared foundation of the Rust gateway: JS value semantics, JS regular
//! expressions and the provider/model tables exported from the JS sources.

#[macro_use]
pub mod re;
pub mod intl;
pub mod js;
pub mod json_error;
pub mod tables;
