//! Clean-room content pack schema definitions and identifiers for Audible.
//!
//! Milestone 1 expands this crate with `reborn-kit` table descriptors for rosters,
//! formations, playbooks, season structures, and palette assets.

/// Current pack format version expected by Audible.
pub const PACK_FORMAT_VERSION: u32 = 1;

#[cfg(test)]
mod tests {
    use super::PACK_FORMAT_VERSION;

    #[test]
    fn pack_format_version_is_nonzero() {
        assert_eq!(PACK_FORMAT_VERSION, 1);
    }
}
