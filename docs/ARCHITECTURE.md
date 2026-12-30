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

- **M0 — Repository & Clean-Room Scaffold** *(done)*: Cargo workspace, CI workflows, documentation, and placeholder `audible-schema` crate.
- **M1 — `audible-schema` & `audible-importer`** *(current; [packs](#3-packs-m1))*: US NES ROM verification, MMC3/PRG/CHR decoding, full base-pack extraction (`packs/base/` locally, `packs/sandbox/` original MIT content in repo), and `reborn-kit` table specs + schema generation.
- **M2 — `audible-core` Simulation & NES Oracle Parity** *(in progress; [core simulation](#4-core-simulation-m2))*: Bevy-free 60Hz startup timing (oracle-verified against an out-of-tree dev-only `jgenesis` NES emulator), `256×240` NES 2C02 software PPU renderer, Preseason/Season/Pro Bowl/Team Data flows, and 11-on-11 on-field football simulation.
- **M3 — Bevy client & RP2A03 audio** *(in progress)*. [`audible-audio`](../crates/audible-audio/src/lib.rs) wires the clean-room `rp2a03` Ricoh RP2A03/RP2A07 APU + `.nsf`/`.nsfe` player onto `kit-audio`, defaulting to authentic NTSC `NesAnalog` hardware synthesis for unmodded play. [`audible-client`](../crates/audible-client/src/lib.rs) launches the playable `256×240` 1:1 integer-scaled Bevy 0.20.1 window (`kit-viewport`, `kit-bevy-shell`, `kit-settings`, live RP2A03 audio bridge), runs the headless `smoke` verifier, and preserves the [startup diagnostic](../README.md#check-input-and-display-timing) (`audible-verify::Observation` readback via `kit-bevy-host`).

---

## 3. Packs (M1)

A pack is a reborn-kit pack: `mod.json` plus one JSON document per table at
the pack root, and the CHR sheets. `packs/base/` is written locally by
`audible-import` from the user's cartridge and never committed;
[`packs/sandbox/`](../packs/README.md) is original MIT content. Overlays
change documents with kit patches under `patches/` and replace sheets under
`assets/`. Draft 2020-12 schemas for every document and every patch, and for
`mod.json` and `settings.json`, live in [`schemas/`](../schemas)
(`cargo run -p audible-schema --bin gen-schemas`).

| Document | Holds |
| --- | --- |
| `teams.json` | 28 teams: offense preference, base formation (read-only: the cartridge picks it in code), kick and punt returner slots, simulation defense, uniform, cutscene and champion palettes (their opaque bytes read-only) |
| `rosters.json` | 28 × 30 slots by position class (2 QB, 10 skill, 5 line, 11 defense, K, P): split name, BCD jersey, face, ratings on the 16-step ladder (6 to 100), simulation values |
| `playbooks.json` | 28 × 8 menu choices |
| `plays.json` | the 8 × 8 play menu (name, formation, 8 script calls) and the offensive and defensive script pools (cartridge script addresses read-only) |
| `all_stars.json` | 2 conferences × 30 entries, each a team and a slot of the entry's position class |
| `schedule.json` | 17 weeks of at most 14 games |
| `season.json` | year, quarter length, clock rate, 17 × 5 computer boost |
| `chr/bank_00.png` … `bank_15.png` | the 16 CHR banks as 128 × 256, 2-bit grayscale PNGs (gray level = palette index), lossless both ways; overlays replace them at `assets/chr/…`, which keeps vanilla saves over a base root. Every mount decodes each sheet from the pack that supplies it and refuses one that is not such a PNG |

The kit's type model holds every table to its row count (28 teams, 30
slots, 8 × 8 menu, 2 × 30 all-stars, 17 weeks of at most 14 games, …) and
names to their character sets (lowercase first names, uppercase last names,
the play-name set). A root error names its document. An overlay error
names the patch file that supplied the value. The kit's joint byte budget
counts both names and one jersey byte per roster slot across every
position class. If the total exceeds 10,550 bytes, the diagnostic names
the root or overlay responsible for the excess. An unmounted, edited
league reports its largest contributors instead.

Audible registers its own rules with the kit at mount. They check the
initial capital of a last name and the 16-character limit for the two
names together, play names without a trailing space, all-star position
classes, self-matches, duplicate team appearances and one-byte script IDs.
Field violations point to the writer of that field. Joint name lengths
and self-matches point to the last patch of the player or game row.
A repeated appearance points to its second occurrence and names the
earlier game. Script IDs belong to the root, since an overlay cannot add
or remove scripts.

The offline validator retains the same mount for its round-trip check.
All seven documents load eagerly, so caller rules and league rules see
each document once. An edited league in memory uses the same checks and
reports the composed pointer without attributing it to a pack.

### Importer

`audible-import <rom-path> <out-dir>` reads an iNES or NES 2.0 file
(mapper 4, 16 × 16 KiB PRG, 16 × 8 KiB CHR, battery, no trainer; an older
dump's tag in header bytes 7-15 is not read as flags), refuses anything but
the US retail image (headerless SHA-1
`0a491b125ca1d8bcebfd19174527d9eec13820d0`, 393,216 bytes), decodes every
table at its documented offset with bank-window and invariant checks,
checks the retail shape (224 games, 16 per team, conference all-stars),
and stages the base pack. It mounts the staged pack and compares both
the league and all 16 decoded CHR banks with the import. A different
but otherwise valid bank fails the check.

For a new output directory the importer renames the entire staged
directory into place. For an empty directory such as `.` or a mount
point it stages inside that directory, keeping the directory's owner,
mode and identity. It installs files without replacing existing entries
and publishes `mod.json` last. On an installation error it rolls back
the entries it created. Missing parents created for a new pack can
remain empty. Use an exclusive destination while importing. A crash
during an in-place installation can leave unpublished files.

Each decoder has an encoder that writes
the same layout into a blank image: tests build synthetic cartridges from
the sandbox league, and a local test (`AUDIBLE_ROM=… cargo test -p
audible-importer --test retail_rom -- --ignored`) proves every byte the
encoder writes equals the user's cartridge. Team name strings are not
modeled yet.

### Dependencies

The kit crates come from `reborn-kit` by git `rev` in `Cargo.toml`.
[Renovate](../renovate.json) groups their updates by Git source. Run
`cargo fetch --locked` while online to populate Cargo’s cache. Then
`cargo test --workspace --frozen` uses that cache and the checked-in
lockfile. [The dependency policy](../deny.toml) lists the permitted sources
and licenses.

---

## 4. Core Simulation (M2)

[`audible-core`](../crates/audible-core/src/lib.rs) has no dependencies.
It models Player 1 input, save-RAM startup classification, the verified
power-on to first four-choice menu startup flow, and the four-choice cursor.
Destination screens, Player 2, save-file decoding, and video timing remain
outside this model.

### Sampling

`Pad` stores A in bit 7 and Right in bit 0. Convert a host mask with A in
bit 0 using `Pad::from_lsb_bits`. Call `PadClock::step` once per host frame.
On a poll, the clock advances one tick and the rising edges are the held
buttons absent at the previous poll. A stall freezes the eight-bit tick,
held buttons and edges. A complete press or release between polls is lost.

In local black-box checks, count a host frame with one or more controller
latches as one poll and a frame with no latches as a stall. Check the
resulting tick, held mask and edges against work RAM at `$0030`, `$0035`
and `$0038`. Multiple reads in one frame must not advance the cursor twice.

### Save classification

`StartMachine::from_save` uses a [`SaveClassifier`](../crates/audible-core/src/save.rs)
to choose the boot path. Supply the header and checksum bias directly, or
derive them once with `from_valid_save` using a separately verified save for
the same version. Calibrating on the candidate would make any 8,192-byte
image pass. Both parameters stay private and are omitted from debug output.

A missing save or a header mismatch takes the initial boot path. With a
matching header, the wrapping sum of the two protected spans plus the bias
must match the stored little-endian checksum. A mismatch selects the longer
recovery path. Wrong-sized images return `SaveError::InvalidLength` before
a machine is created. Callers with an established `StartupCondition` can
still use `StartMachine::new`.

### Startup timing

Give `StartMachine` the starting save condition and one Player 1 button
mask per host frame. The machine determines whether to poll. This lets
a verification run compare its decisions with independent controller
latches without reading the emulator to advance the simulation.

The first five frames stall. Boot then polls for the duration below and
stalls once more. Frame numbers start at zero.

| Starting save condition | Boot polls | Final boot stall |
| --- | ---: | ---: |
| Missing, blank or invalid header | 42 | 47 |
| Valid header with damaged payload | 54 | 59 |
| Valid existing save | 13 | 18 |

With a valid save, changing buttons during boot can shift the last stall.
The model accepts at most one uninterrupted press of a fixed button mask
during those 13 polls. It reports further changes as an error.

Count intro frames from the final boot stall. A new A, B, Select or Start
press can skip the intro from frame 6 onward. Without a skip the intro
stalls on frames 514, 848, 850, 1605, 1750 and 1751. Frame 1879 enters
the unsupported demo path.

A skip advances through one poll and two stalls before the title screen.
The title ignores the first eight polls, then accepts a fresh A or Start
press. Holding exactly B and Left selects an unsupported alternate path.
Pressing both while another button stays held leaves the title active.
After title confirmation, frames 122 and 124 stall. The cursor appears on frame 131
and accepts input on frame 132. Unsupported inputs and transitions leave
the state and clock unchanged.

### Menu navigation

`FourChoiceCursor` moves when Up or Down is held on entry. The first
repeat comes 20 polled ticks later and the following ones every eight.
Both directions share one timer. Switching directly from Up to Down
continues the countdown. A poll without either clears it. Diagonals and
other buttons leave vertical navigation active.

A fresh A press selects the row **after** movement on that tick. Compare
the row, countdown and sprite Y against `$00E1`, `$00E6` and `$0200` on
the same frame. The Y coordinate is `0x50 + 0x10 × row` until selection,
then `0xF0`. After exit, reset the cursor before stepping it again.
Opposing directions or pressed bits outside the held mask return a typed
error without changing the cursor.

### Verification

[`audible-verify`](../crates/audible-verify/src/lib.rs) uses
`kit-oracle` to feed the same held buttons to a reference adapter and a
`StartCandidate` at each host frame, including frames that miss a pulse.
`audible-core` stays dependency-free. The caller supplies the adapter and
its local media.

Every comparison checks the clock (`$0030`), held buttons (`$0035`) and
rising edges (`$0038`). The candidate stage selects the extra fields to
check. During the menu these are the cursor index (`$00E1`), repeat timer
(`$00E6`) and sprite Y (`$0200`). On exit only the hidden sprite Y
(`0xF0`) is checked alongside the controller and clock. The next screen
can already have reused the cursor bytes.

The first mismatch stops both hosts and names the field, values and host
frames. On success, compare `Verified::active_cursor` with the expected
menu interval in the trace before claiming menu coverage. The interval
includes only active cursor checks from this call. A boot-only prefix can
pass with no menu observations. An exit check does not verify the selected
destination.

Beyond startup RAM, `audible-verify` also provides lockstep verification
modules for structural `Ppu2C02` hardware state (`VideoInspect`), 6-bit
palette-indexed and `Rgb24` frames (`IndexedVideo` / `Video` + `FrameReceipt`),
per-frame `$4000..=$4017` RP2A03 register write logs (`EventTrace`), 8 KiB
`SaveRam`, `PatchRam`-seeded deterministic micro-scenarios, and two-emulator
cross-checking; see [docs/ORACLE.md](ORACLE.md) for the out-of-tree adapter
contract.
