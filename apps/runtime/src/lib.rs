#![recursion_limit = "256"]

mod agent_settings;
mod auth;
mod autonomy_defaults;
mod browser;
mod browser_convert;
mod browser_stream;
mod catalog_convert;
mod catalog_ops;
mod config_ops;
mod connection;
pub mod connector;
mod convert;
mod coordination;
mod credential;
mod cursor;
mod decision;
mod dispatch;
pub mod dots;
mod ephemeral;
mod event_subscribe;
#[cfg(test)]
#[path = "../../core/tests/filesystem_fixture.rs"]
mod filesystem_fixture;
mod form;
mod fs;
mod goal_decisions;
mod guardrail;
mod handlers;
mod health;
mod ids;
mod incident;
mod index_subscribe;
mod integration;
mod integration_convert;
mod integration_switches;
mod interaction;
mod isolated_browser;
mod keep_awake;
mod large;
pub mod launch;
mod liveness;
mod location_ops;
mod locations;
mod log;
mod mcp;
mod mcp_convert;
mod meeting;
mod message;
mod monitoring;
mod monitoring_provider;
mod older_peer;
mod permission;
mod platform_services;
mod production;
mod project;
mod project_copy;
mod prompt_attachments;
mod provider_usage;
mod pty;
mod pty_stream;
mod question;
mod remote_derived;
mod server;
mod services;
mod session_attachment;
mod session_attachment_upload;
mod session_autonomy;
mod session_create;
mod session_helpers;
mod session_ingress;
mod session_list;
mod session_outstanding;
mod session_placement;
mod session_read_models;
mod session_reply;
mod session_revert;
mod session_review;
mod session_scenario;
mod session_services;
mod session_state;
mod session_subagent;
mod shell;
mod telemetry;
mod tracks;
mod transcript;
pub mod update_state;
mod usage;
mod usage_accounting;
mod usage_dashboard;
mod vcs;
mod voice;
pub mod voice_media;
mod wire_trace;

pub use auth::LocalAuth;
pub use dispatch::{Boxed, Bulk, Dispatcher, Failure, Invocation, RegistrationError, Settled};
pub use handlers::standard;
pub use locations::{
    Configuration, HelperEnvironment, HelperProvider, LocationServices, Locations, ServiceSet,
    SnapshotSettings,
};
pub use production::owner::{Handle, Joined, OwnerFailure, ProductionOwner, Report};
pub use production::{Composed, Production};
pub use server::{Server, serve, serve_with};
pub use services::{
    CatalogProvider, CatalogServices, CatalogTask, Core, DestinationServices, Environment,
    Identity, IsolatedBrowserResolver, PlatformResolver, PlatformServices, ProviderUsageResolver,
    ProviderUsageServices, Services, SessionServices, Subscriptions,
};
pub use services::{IntegrationResolver, IntegrationServices, McpResolver};
pub use session_attachment_upload::{Appended, Clock, Piece, Staging};
