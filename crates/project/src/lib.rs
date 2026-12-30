//! What an edited video consists of: clips on layers, in time, with effects.
//!
//! This is only a description. Source files are never changed, and nothing
//! here reads them.
#![forbid(unsafe_code)]

mod edit;
mod file;
mod history;
mod model;
mod motion;

pub use edit::{Edge, snap};
pub use file::{ProjectError, is_local};
pub use history::History;
pub use model::*;
pub use motion::{Movement, Shown, Step, Transition, TransitionKind};
