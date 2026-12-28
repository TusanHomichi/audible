//! Audible's content-pack schema, built on `reborn-kit`.
//!
//! - [`spec`]: the kit type model and placement of every document;
//! - [`model`]: typed records ([`League`]) and their wire form;
//! - [`rules`]: league rules for the kit's post-merge checks;
//! - [`ext`]: the `mod.json` block, the save presentation policy and the
//!   `settings.json` block;
//! - [`chr`]: CHR banks to and from lossless tile sheet PNGs;
//! - [`mount`]: loading a pack set, reading its league and decoding its
//!   sheets;
//! - [`schemas`]: generated Draft 2020-12 schemas;
//! - [`position`] and [`rating`]: roster slots and the rating ladder.

pub mod chr;
mod expr_decl;
pub mod expr_rules;
pub mod ext;
pub mod finding;
pub mod model;
pub mod mount;
pub mod position;
pub mod rating;
pub mod rules;
pub mod schemas;
pub mod spec;

pub use expr_rules::CompiledRules;
pub use ext::{
    AspectMode, AudibleExt, AudibleSettings, AudioSettings, AudioSource, GraphicsSettings,
    NesAudioFilter, PRESENTATION, ScalingFilter,
};
pub use finding::Finding;
pub use model::League;
