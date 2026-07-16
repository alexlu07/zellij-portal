//! Domain layer for the Zessionizer plugin.
//!
//! This module contains the core domain types and business logic for the plugin,
//! independent of Zellij-specific APIs or infrastructure concerns. It follows
//! domain-driven design principles by keeping business rules isolated from external
//! dependencies.
//!
//! # Organization
//!
//! - [`error`]: Error types and result aliases
//! - [`project`]: Project domain model and operations
//!
//! # Examples
//!
//! ```
//! use zessionizer::domain::{Project, Result};
//!
//! fn create_project() -> Result<Project> {
//!     Ok(Project::new(
//!         "/home/user/code/myproject".to_string(),
//!         "myproject".to_string()
//!     ))
//! }
//! ```

pub mod error;
pub mod naming;
pub mod project;

pub use error::{Result, ZessionizerError};
pub use naming::{
    is_managed, managed_target, to_display_name, to_real_session_name, SESSION_NAME_SEP,
};
pub use project::Project;
