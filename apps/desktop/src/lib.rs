#[cfg(target_os = "macos")]
mod appkit;
pub mod application;
pub mod artifact;
pub mod atelier;
pub mod attention;
pub mod backend;
pub mod captured_origin;
pub mod client;
#[cfg(test)]
mod command_palette_tests;
pub mod commands;
pub mod companion;
pub mod connection;
pub mod dot_thread;
pub mod editor_context;
pub mod files;
pub mod folders;
pub mod fonts;
#[cfg(target_os = "macos")]
pub mod gpui_host;
#[cfg(target_os = "macos")]
pub mod gpui_input;
#[cfg(target_os = "macos")]
pub mod gpui_view;
pub mod inspector;
pub mod interaction;
pub mod keyboard;
pub mod live_control;
pub(crate) mod live_overlay;
pub mod management;
pub mod meeting;
pub mod members;
pub mod mesh_artifact;
mod model_picker;
pub mod palette;
pub mod paste;
pub mod pending;
pub mod preferences;
pub mod presentation;
pub mod project_home;
pub mod project_notify;
pub mod quota_interval;
#[cfg(any(target_os = "macos", test))]
mod reasoning_markdown;
#[cfg(any(target_os = "macos", test))]
mod reasoning_syntax;
pub mod resources;
pub mod runtime;
pub mod scenario_sync;
#[cfg(test)]
mod session_rail_tests;
pub mod session_tools;
pub mod settings;
pub mod shortcuts;
pub mod slash;
pub mod stash;
#[cfg(test)]
mod surface_inventory_tests;
pub mod team;
pub mod team_control;
pub mod timeline;
pub mod ui;
#[cfg(test)]
mod ui_state_tests;
mod unsent;
mod updates;
pub mod usage;
pub mod video;
mod view;
#[cfg(target_os = "macos")]
pub mod voice;
pub mod voice_audio;
pub mod workbench;
#[cfg(test)]
mod workbench_tests;
pub mod workspace;

pub use application::{ApplicationError, DesktopApplication};
pub use workspace::{Workspace, WorkspaceError};
