//! `postiz-core`: Runtime-agnostic core for `postiz-my`.
//!
//! Compiles identically for native self-hosted servers (`postiz-server`) and
//! Cloudflare Workers (`postiz-worker`, `wasm32-unknown-unknown`).

pub mod ai;
pub mod api;
pub mod crypto;
pub mod domain;
pub mod jobs;
pub mod ports;
pub mod providers;
pub mod security;
