//! The play menu and the shared script pools (`plays.json`).

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The scripts a menu play runs against one defensive call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Call {
    /// Offensive script id (a key of `offense_scripts`).
    pub offense: u16,
    /// Defensive reaction script id (a key of `defense_scripts`).
    pub defense: u16,
}

/// One selectable menu play.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MenuPlay {
    /// Menu name, at most 15 characters of `A`-`Z`, `0`-`9`, space and
    /// `;` (the cartridge pads it with spaces; trailing spaces are not
    /// spelled).
    pub name: String,
    /// Formation id `0x04..=0x15`.
    pub formation: u8,
    /// The scripts for each of the 8 defensive calls.
    pub calls: [Call; 8],
}

/// One entry of a shared script pool. The script bytecode is not decoded
/// yet; a base pack records where the cartridge keeps each player's
/// script so later importers can find it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptEntry {
    /// The 11 per-player script addresses the cartridge stores (read-only,
    /// only in packs imported from a cartridge).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cartridge_scripts: Option<[u16; 11]>,
}

/// `plays.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plays {
    /// 8 menu slots (0-3 run, 4-7 pass) of 8 options each. A play belongs
    /// to its slot: it cannot move to another.
    pub menu: Vec<Vec<MenuPlay>>,
    /// The offensive script pool, by id.
    pub offense_scripts: BTreeMap<u16, ScriptEntry>,
    /// The defensive reaction pool, by id.
    pub defense_scripts: BTreeMap<u16, ScriptEntry>,
}
