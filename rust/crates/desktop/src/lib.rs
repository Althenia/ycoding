#[cfg(target_os = "macos")]
pub mod appkit;
pub mod application;
pub mod backend;
pub mod client;
pub mod connection;
pub mod folders;
pub mod pending;
pub mod preferences;
pub mod resources;
pub mod ui;
mod view;
pub mod workspace;

pub use application::{ApplicationError, DesktopApplication};
pub use workspace::{Workspace, WorkspaceError};
