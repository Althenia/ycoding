#[cfg(target_os = "macos")]
pub mod appkit;
pub mod application;
pub mod attention;
pub mod backend;
pub mod client;
pub mod commands;
pub mod companion;
pub mod connection;
pub mod folders;
pub mod keyboard;
pub mod management;
pub mod members;
pub mod palette;
pub mod pending;
pub mod preferences;
pub mod presentation;
pub mod resources;
pub mod settings;
pub mod shortcuts;
pub mod slash;
pub mod stash;
pub mod team;
pub mod ui;
mod view;
pub mod workspace;

pub use application::{ApplicationError, DesktopApplication};
pub use workspace::{Workspace, WorkspaceError};
