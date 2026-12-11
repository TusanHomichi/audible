//! Playbooks, the play menu, defensive reactions and the script pools.

use crate::error::{LayoutError, Problem, Reader, Writer};
use crate::layout::{
    DEFENSE_POOL, DEFENSE_POOL_IDS, MENU, MENU_RECORD, OFFENSE_POOL, PLAYBOOKS, POOL_ENTRY,
    REACTIONS, SCRIPT_ADDRESSES,
};
use audible_schema::model::{Call, MenuPlay, Playbook, Plays, ScriptEntry};
use audible_schema::rules::{MENU_OPTIONS, MENU_SLOTS, TEAM_COUNT};
use audible_schema::spec::{FORMATIONS, PLAY_NAME_CHARS};
use std::collections::BTreeMap;

const NAME: usize = PLAY_NAME_CHARS as usize;
const CALLS: usize = 8;
const UNUSED: u16 = 0xFFFF;
/// Offensive pool entries that fit before the defensive pool.
const OFFENSE_POOL_CAPACITY: usize = (DEFENSE_POOL - OFFENSE_POOL) / POOL_ENTRY;

/// Decodes the 28 playbooks: 8 nibbles each, slot `2k` in byte `k`'s
/// high nibble and slot `2k + 1` in its low nibble.
pub(crate) fn decode_playbooks(prg: &[u8]) -> Result<Vec<Playbook>, LayoutError> {
    let r = Reader::new(prg, "playbooks");
    (0..TEAM_COUNT)
        .map(|t| {
            let at = PLAYBOOKS + 4 * t;
            let bytes = r.bytes(at, 4)?;
            let mut book = [0u8; MENU_SLOTS];
            for (slot, option) in book.iter_mut().enumerate() {
                let b = bytes[slot / 2];
                *option = if slot % 2 == 0 { b >> 4 } else { b & 0x0F };
                if usize::from(*option) >= MENU_OPTIONS {
                    let found = (*option).into();
                    return Err(r.fail(at + slot / 2, Problem::OutOfRange { found, max: 7 }));
                }
            }
            Ok(book)
        })
        .collect()
}

/// Writes the playbooks.
pub(crate) fn encode_playbooks(prg: &mut [u8], books: &[Playbook]) -> Result<(), LayoutError> {
    let mut w = Writer::new(prg, "playbooks");
    if books.len() != TEAM_COUNT {
        return Err(w.fail(
            PLAYBOOKS,
            Problem::NotEncodable {
                reason: format!("{TEAM_COUNT} playbooks expected"),
            },
        ));
    }
    for (t, book) in books.iter().enumerate() {
        let at = PLAYBOOKS + 4 * t;
        let mut bytes = [0u8; 4];
        for (slot, option) in book.iter().enumerate() {
            let v = w.check(at + slot / 2, (*option).into(), 7)?;
            bytes[slot / 2] |= if slot % 2 == 0 { v << 4 } else { v };
        }
        w.put(at, &bytes)?;
    }
    Ok(())
}

fn script_entry(r: &Reader<'_>, at: usize) -> Result<Option<[u16; 11]>, LayoutError> {
    let mut words = [0u16; 11];
    for (i, w) in words.iter_mut().enumerate() {
        *w = r.word(at + 2 * i)?;
    }
    if words.iter().all(|w| *w == UNUSED) {
        return Ok(None);
    }
    if words.contains(&UNUSED) {
        return Err(r.fail(at, Problem::PartialScript));
    }
    if let Some((i, p)) = words
        .iter()
        .enumerate()
        .find(|(_, p)| !SCRIPT_ADDRESSES.contains(p))
    {
        return Err(r.fail(at + 2 * i, Problem::PointerOutsideWindow { pointer: *p }));
    }
    Ok(Some(words))
}

/// A script pool by id.
type Pool = BTreeMap<u16, ScriptEntry>;

fn pools(prg: &[u8]) -> Result<(Pool, Pool), LayoutError> {
    let r = Reader::new(prg, "offensive script pool");
    let mut offense = BTreeMap::new();
    // The offensive pool is read as a dense array ending at the first
    // unused entry, which must be unused throughout like any other.
    for id in 0..OFFENSE_POOL_CAPACITY {
        let Some(words) = script_entry(&r, OFFENSE_POOL + POOL_ENTRY * id)? else {
            break;
        };
        offense.insert(
            u16::try_from(id).expect("small"),
            ScriptEntry {
                cartridge_scripts: Some(words),
            },
        );
    }
    let r = Reader::new(prg, "defensive script pool");
    let mut defense = BTreeMap::new();
    for id in 0..DEFENSE_POOL_IDS {
        if let Some(words) = script_entry(&r, DEFENSE_POOL + POOL_ENTRY * id)? {
            defense.insert(
                u16::try_from(id).expect("small"),
                ScriptEntry {
                    cartridge_scripts: Some(words),
                },
            );
        }
    }
    Ok((offense, defense))
}

fn play_name(r: &Reader<'_>, at: usize) -> Result<String, LayoutError> {
    let bytes = r.bytes(at, NAME)?;
    if let Some(i) = bytes
        .iter()
        .position(|b| !(b.is_ascii_uppercase() || b.is_ascii_digit() || *b == b' ' || *b == b';'))
    {
        let found = bytes[i].into();
        return Err(r.fail(
            at + i,
            Problem::OutOfRange {
                found,
                max: u32::from(b'Z'),
            },
        ));
    }
    Ok(String::from_utf8_lossy(bytes)
        .trim_end_matches(' ')
        .to_owned())
}

/// Decodes the menu, the reactions and both pools, and checks every menu
/// play's scripts are defined.
pub(crate) fn decode_plays(prg: &[u8]) -> Result<Plays, LayoutError> {
    let (offense_scripts, defense_scripts) = pools(prg)?;
    let r = Reader::new(prg, "menu plays");
    let mut menu = Vec::with_capacity(MENU_SLOTS);
    for slot in 0..MENU_SLOTS {
        let mut options = Vec::with_capacity(MENU_OPTIONS);
        for option in 0..MENU_OPTIONS {
            let index = slot * MENU_OPTIONS + option;
            let at = MENU + MENU_RECORD * index;
            let name = play_name(&r, at)?;
            let formation = r.byte(at + NAME)?;
            if !(FORMATIONS.0..=FORMATIONS.1).contains(&i64::from(formation)) {
                let max = u32::try_from(FORMATIONS.1).unwrap_or(0);
                return Err(r.fail(
                    at + NAME,
                    Problem::OutOfRange {
                        found: formation.into(),
                        max,
                    },
                ));
            }
            let ids = r.bytes(at + NAME + 1, CALLS)?;
            let reactions = r.bytes(REACTIONS + CALLS * index, CALLS)?;
            let mut calls = [Call {
                offense: 0,
                defense: 0,
            }; CALLS];
            for (c, call) in calls.iter_mut().enumerate() {
                let (o, d) = (ids[c], reactions[c]);
                if !offense_scripts.contains_key(&u16::from(o)) {
                    return Err(r.fail(at + NAME + 1 + c, Problem::UndefinedScript { id: o }));
                }
                if !defense_scripts.contains_key(&u16::from(d)) {
                    return Err(r.fail(
                        REACTIONS + CALLS * index + c,
                        Problem::UndefinedScript { id: d },
                    ));
                }
                *call = Call {
                    offense: o.into(),
                    defense: d.into(),
                };
            }
            options.push(MenuPlay {
                name,
                formation,
                calls,
            });
        }
        menu.push(options);
    }
    Ok(Plays {
        menu,
        offense_scripts,
        defense_scripts,
    })
}

fn put_entry(w: &mut Writer<'_>, at: usize, entry: &ScriptEntry) -> Result<(), LayoutError> {
    let words = entry.cartridge_scripts.ok_or_else(|| {
        w.fail(
            at,
            Problem::NotEncodable {
                reason: "a cartridge needs each script's addresses".into(),
            },
        )
    })?;
    for (i, word) in words.iter().enumerate() {
        if !SCRIPT_ADDRESSES.contains(word) {
            return Err(w.fail(at + 2 * i, Problem::PointerOutsideWindow { pointer: *word }));
        }
        w.word(at + 2 * i, *word)?;
    }
    Ok(())
}

/// Writes the menu, reactions and both pools into a blank image (the
/// offensive pool ends with an unused entry).
pub(crate) fn encode_plays(prg: &mut [u8], plays: &Plays) -> Result<(), LayoutError> {
    let mut w = Writer::new(prg, "script pools");
    let dense = plays
        .offense_scripts
        .keys()
        .copied()
        .eq(0..u16::try_from(plays.offense_scripts.len()).unwrap_or(0));
    if !dense || plays.offense_scripts.len() >= OFFENSE_POOL_CAPACITY {
        return Err(w.fail(
            OFFENSE_POOL,
            Problem::NotEncodable {
                reason: format!(
                    "offensive script ids must be 0..n with n < {OFFENSE_POOL_CAPACITY}"
                ),
            },
        ));
    }
    for (id, entry) in &plays.offense_scripts {
        put_entry(&mut w, OFFENSE_POOL + POOL_ENTRY * usize::from(*id), entry)?;
    }
    let end = OFFENSE_POOL + POOL_ENTRY * plays.offense_scripts.len();
    w.put(end, &[0xFF; POOL_ENTRY])?;
    for id in 0..DEFENSE_POOL_IDS {
        let at = DEFENSE_POOL + POOL_ENTRY * id;
        match plays
            .defense_scripts
            .get(&u16::try_from(id).expect("small"))
        {
            Some(entry) => put_entry(&mut w, at, entry)?,
            None => w.put(at, &[0xFF; POOL_ENTRY])?,
        }
    }
    if let Some(id) = plays
        .defense_scripts
        .keys()
        .find(|id| usize::from(**id) >= DEFENSE_POOL_IDS)
    {
        return Err(w.fail(
            DEFENSE_POOL,
            Problem::OutOfRange {
                found: (*id).into(),
                max: 255,
            },
        ));
    }
    let mut w = Writer::new(w.prg, "menu plays");
    if plays.menu.len() != MENU_SLOTS || plays.menu.iter().any(|o| o.len() != MENU_OPTIONS) {
        return Err(w.fail(
            MENU,
            Problem::NotEncodable {
                reason: "an 8 x 8 menu expected".into(),
            },
        ));
    }
    for (slot, options) in plays.menu.iter().enumerate() {
        for (option, play) in options.iter().enumerate() {
            let index = slot * MENU_OPTIONS + option;
            let at = MENU + MENU_RECORD * index;
            if play.name.len() > NAME {
                return Err(w.fail(
                    at,
                    Problem::Overflow {
                        needed: play.name.len(),
                        available: NAME,
                    },
                ));
            }
            let mut record = [b' '; MENU_RECORD];
            record[..play.name.len()].copy_from_slice(play.name.as_bytes());
            record[NAME] = play.formation;
            let mut reactions = [0u8; CALLS];
            for (c, call) in play.calls.iter().enumerate() {
                record[NAME + 1 + c] = w.check(at + NAME + 1 + c, call.offense.into(), 255)?;
                reactions[c] = w.check(REACTIONS + CALLS * index + c, call.defense.into(), 255)?;
            }
            w.put(at, &record)?;
            w.put(REACTIONS + CALLS * index, &reactions)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playbook_nibbles_read_high_then_low() {
        let mut prg = vec![0u8; PLAYBOOKS + 4 * TEAM_COUNT];
        prg[PLAYBOOKS..PLAYBOOKS + 4].copy_from_slice(&[0x52, 0x07, 0x61, 0x34]);
        let books = decode_playbooks(&prg).expect("decodes");
        assert_eq!(books[0], [5, 2, 0, 7, 6, 1, 3, 4]);
        prg[PLAYBOOKS + 1] = 0x08;
        assert!(decode_playbooks(&prg).is_err(), "option 8 does not exist");
    }

    /// An image holding `used` offensive entries, an all-unused terminator
    /// and an empty defensive pool.
    fn pool_image(used: usize) -> Vec<u8> {
        let mut prg = vec![0xFF; DEFENSE_POOL + POOL_ENTRY * DEFENSE_POOL_IDS];
        for id in 0..used {
            let at = OFFENSE_POOL + POOL_ENTRY * id;
            for k in 0..11u16 {
                let word = 0xA000 + 2 * k;
                prg[at + 2 * usize::from(k)..][..2].copy_from_slice(&word.to_le_bytes());
            }
        }
        prg
    }

    #[test]
    fn the_offensive_terminator_is_unused_throughout() {
        let (offense, defense) = pools(&pool_image(2)).expect("two entries, then the end");
        assert_eq!(offense.len(), 2);
        assert!(defense.is_empty());
        let mut prg = pool_image(2);
        let end = OFFENSE_POOL + POOL_ENTRY * 2;
        prg[end + 20..end + 22].copy_from_slice(&0xA000u16.to_le_bytes());
        assert_eq!(
            pools(&prg),
            Err(LayoutError::new(
                "offensive script pool",
                end,
                Problem::PartialScript
            )),
            "a terminator whose last word is in use"
        );
    }

    #[test]
    fn pool_entries_are_all_used_all_unused_or_refused() {
        let mut prg = vec![0xFFu8; 64];
        let r = Reader::new(&prg, "t");
        assert_eq!(script_entry(&r, 0).expect("unused"), None);
        prg[..2].copy_from_slice(&0xA123u16.to_le_bytes());
        let r = Reader::new(&prg, "t");
        assert_eq!(script_entry(&r, 0), Err(r.fail(0, Problem::PartialScript)));
        for i in 0..11 {
            prg[2 * i..2 * i + 2].copy_from_slice(&(0xA000 + 2 * i as u16).to_le_bytes());
        }
        let r = Reader::new(&prg, "t");
        assert_eq!(
            script_entry(&r, 0).expect("used").map(|w| w[10]),
            Some(0xA014)
        );
        prg[4..6].copy_from_slice(&0xC000u16.to_le_bytes());
        let r = Reader::new(&prg, "t");
        assert!(script_entry(&r, 0).is_err(), "outside the script window");
    }
}
