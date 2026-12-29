//! Native, offline-first execution core. No UI dependencies.
#![forbid(unsafe_code)]

#[cfg(feature = "acp")]
pub mod acp;
pub mod archive;
pub mod billing;
pub mod context;
pub mod health;
pub mod history;
pub mod mcp;
pub mod mcp_wire;
#[cfg(feature = "plugins")]
pub mod plugin;
pub mod preflight;
pub mod protocol;
pub mod review;
pub mod runner;
pub mod scheduler;
pub mod stream;
pub mod summary;
pub mod team;
pub mod tools;
pub mod view;
pub mod worker;
pub mod workspace;
