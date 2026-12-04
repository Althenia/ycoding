pub mod channel;
pub mod composition;
pub mod control;
pub mod core_adapter;
pub mod direct_mcp;
pub mod dot_events;
pub mod dot_projects;
pub mod error;
pub mod handler;
pub mod json;
pub mod native_events;
pub mod policy_bridge;
pub mod readiness;
pub mod scope_services;
pub mod service;
pub mod session;
pub mod types;
pub mod wire_base;
pub mod wire_env;
pub mod wire_fs;
pub mod wire_http;
pub mod wire_process;

#[cfg(test)]
mod tests;
