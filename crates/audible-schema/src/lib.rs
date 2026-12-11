//! Audible's content-pack schema, built on `reborn-kit`.
//!
//! - [`spec`]: the kit type model and placement of every document;
//! - [`model`]: typed records ([`League`]) and their wire form;
//! - [`rules`]: post-merge rules the kit cannot express;
//! - [`ext`]: the `mod.json` block, the save presentation policy and the
//!   `settings.json` block;
//! - [`mount`]: loading a pack set and reading its league;
//! - [`schemas`]: generated Draft 2020-12 schemas;
//! - [`position`] and [`rating`]: roster slots and the rating ladder.

pub mod ext;
pub mod finding;
pub mod model;
pub mod mount;
pub mod position;
pub mod rating;
pub mod rules;
pub mod schemas;
pub mod spec;

pub use ext::{AudibleExt, AudibleSettings};
pub use finding::Finding;
pub use model::League;
