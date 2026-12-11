# Audible — Architecture & Milestone Plan

> An independent, MIT-licensed, 100% Rust + Bevy clean-room engine targeting
> *Tecmo Super Bowl* (US NES, user-supplied ROM required), built on `reborn-kit`
> from day one. Not affiliated with or endorsed by Koei Tecmo, the NFL, or the NFLPA.

---

## 1. Design Principles

1. **Clean-Room & Zero Copyrighted Assets**
   - Zero ROM bytes, extracted graphics/audio/data, disassembly dumps, or third-party trademarks in code, crate names, binaries, or tracked files.
   - Clean-room implementation using documented cartridge data facts only; never copy code from unlicensed third-party tools or disassemblies.
   - Users supply their own legally obtained US NES iNES ROM (headerless `PRG` + `CHR` verified by SHA-1; see [the importer](#importer)).
2. **Built on `reborn-kit` from Day 1**
   - `audible-schema` expresses team rosters, stats, playbooks, season calendars, leaderboards, and palette/graphics tables through `reborn-kit` (`kit-pack`) seams instead of duplicating patch, resolver, schema, or settings logic.
3. **Deterministic Bevy-Free Core (`audible-core`)**
   - All 60Hz game physics, play execution, clock, season state, and RNG stay pure Rust and deterministically verifiable against an out-of-tree dev-only NES oracle.

---

## 2. Milestones

- **M0 — Repository & Clean-Room Scaffold** *(done)*: workspace layout, Nix flake + CI workflows, documentation, and placeholder `audible-schema` crate.
- **M1 — `audible-schema` & `audible-importer`** *(current; [packs](#3-packs-m1))*: US NES ROM verification, MMC3/PRG/CHR decoding, full base-pack extraction (`packs/base/` locally, `packs/sandbox/` original MIT content in repo), and `reborn-kit` table specs + schema generation.
- **M2 — `audible-core` Simulation & NES Oracle Parity**: Bevy-free 60Hz play/season simulation cross-checked against an out-of-tree dev-only NES emulator oracle.
- **M3 — `audible-client` Bevy Frontend**: native rendering, audio, input, settings, and mod manager using the shared Bevy shell.

---

## 3. Packs (M1)

A pack is a reborn-kit pack: `mod.json` plus one JSON document per table at
the pack root, and the CHR sheets. `packs/base/` is written locally by
`audible-import` from the user's cartridge and never committed;
[`packs/sandbox/`](../packs/README.md) is original MIT content. Overlays
change documents with kit patches under `patches/` and replace sheets under
`assets/`. Draft 2020-12 schemas for every document and every patch live in
[`schemas/`](../schemas) (`cargo run -p audible-schema --bin gen-schemas`).

| Document | Holds |
| --- | --- |
| `teams.json` | 28 teams: offense preference, base formation (read-only: the cartridge picks it in code), kick and punt returner slots, simulation defense, uniform, cutscene and champion palettes (their opaque bytes read-only) |
| `rosters.json` | 28 × 30 slots by position class (2 QB, 10 skill, 5 line, 11 defense, K, P): split name, BCD jersey, face, ratings on the 16-step ladder (6 to 100), simulation values |
| `playbooks.json` | 28 × 8 menu choices |
| `plays.json` | the 8 × 8 play menu (name, formation, 8 script calls) and the offensive and defensive script pools (cartridge script addresses read-only) |
| `all_stars.json` | 2 conferences × 30 entries, each a team and a slot of the entry's position class |
| `schedule.json` | 17 weeks of at most 14 games |
| `season.json` | year, quarter length, clock rate, 17 × 5 computer boost |
| `chr/bank_00.png` … `bank_15.png` | the 16 CHR banks as 128 × 256, 2-bit grayscale PNGs (gray level = palette index), lossless both ways; overlays replace them at `assets/chr/…`, which keeps vanilla saves over a base root |

Rules the kit's type model cannot express yet run after composition in
`audible_schema::rules`, each a candidate for a kit feature: the joint
10,550-byte name heap (a kit budget sums one field of one top-level table;
this one spans first and last names in a nested slot table), the name
character sets and joint 16-character limit (`Str` has no charset), exact
row counts (dense tables set no minimum), all-star position classes, games
per week and one-byte script ids.

### Importer

`audible-import <rom-path> <out-dir>` reads an iNES or NES 2.0 file
(mapper 4, 16 × 16 KiB PRG, 16 × 8 KiB CHR, battery, no trainer), refuses
anything but the US retail image (headerless SHA-1
`0a491b125ca1d8bcebfd19174527d9eec13820d0`, 393,216 bytes), decodes every
table at its documented offset with bank-window and invariant checks,
checks the retail shape (224 games, 16 per team, conference all-stars),
writes the base pack to an absent or empty directory and mounts it through
the kit before reporting counts. Each decoder has an encoder that writes
the same layout into a blank image: tests build synthetic cartridges from
the sandbox league, and a local test (`AUDIBLE_ROM=… cargo test -p
audible-importer --test retail_rom -- --ignored`) proves every byte the
encoder writes equals the user's cartridge. Team name strings are not
modeled yet.

### Dependencies

The kit crates come from `reborn-kit` by git `rev` in `Cargo.toml`.
Renovate moves the three together (`renovate.json`); crane vendors the
pinned commit with `builtins.fetchGit`, so `nix flake check` needs no hash
and builds offline once evaluated; `deny.toml` allows that one git source
beside crates.io and permissive licences only.
