//! The gateway in front of the Node server: it answers what it can itself and
//! passes everything else on.

mod api;
pub mod auth;
mod aws;
mod bedrock;
pub mod chat;
mod codex;
pub mod combo;
pub mod core;
pub mod dashboard;
mod devin;
pub mod executor;
mod files;
pub mod gemini;
pub mod guard;
pub mod http;
pub mod info;
mod jwt;
pub mod kinds;
pub mod live;
pub mod log;
pub mod media;
pub mod models;
pub mod names;
pub mod node;
pub mod ollama;
mod opencode;
pub mod proxy;
pub mod pump;
pub mod reply;
pub mod semaphore;
pub mod server;
pub mod state;
pub mod trace;
mod tokens;
mod vertex;
