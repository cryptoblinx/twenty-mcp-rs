//! Read-only MCP server for [Twenty CRM](https://github.com/twentyhq/twenty).
//!
//! One process serves one workspace, configured by `TWENTY_API_URL` and `TWENTY_API_KEY`.
//! The HTTP client only issues `GET` requests to the REST API.

pub mod client;
pub mod config;
pub mod metadata;
pub mod sensitivity;
pub mod server;
pub mod util;

pub use config::Config;
pub use server::TwentyServer;
