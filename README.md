# Audible

**Audible** is an independent, MIT-licensed, clean-room Rust + Bevy engine
reimplementation compatible with *Tecmo Super Bowl* (US NES, user-supplied
retail ROM required).

> **Non-affiliation disclaimer:** Audible is an independent clean-room project
> and is not affiliated with, endorsed by, or sponsored by Koei Tecmo, the NFL,
> or the NFLPA. Users must supply their own legally obtained US NES ROM. Zero
> ROM bytes, copyrighted art/audio, or third-party trademarks are distributed in
> this repository.

## Architecture & Milestones

See [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) for the full design and
milestone roadmap:

- `audible-schema` — the pack documents, their `reborn-kit` type model, rules, 1:1 settings defaults, and generated [schemas](schemas).
- `audible-importer` — pure-Rust US NES ROM verifier and base-pack extractor.
- `audible-core` — dependency-free deterministic 60Hz core: [verified startup timing](docs/ARCHITECTURE.md#4-core-simulation-m2), `256×240` NES 2C02 software PPU renderer, Preseason/Season/Pro Bowl/Team Data modes, and 11-on-11 on-field football simulation.
- `audible-audio` — Bevy-free NES Ricoh RP2A03 hardware APU synthesizer (`rp2a03` + `kit-audio`), `.nsf`/`.nsfe` streaming player, and content-pack audio router defaulting to authentic NTSC `NesAnalog` output.
- `audible-verify` — [`kit-oracle` lockstep verification library](docs/ARCHITECTURE.md#verification) for `audible-core` over caller-supplied reference adapters.
- `audible-client` — playable Bevy 0.20.1 desktop client (`256×240` 1:1 integer-scaled display via `kit-viewport`, live RP2A03 audio, `kit-bevy-shell` overlays, `kit-settings` persistence), headless `smoke` verifier, and [startup diagnostic](#check-input-and-display-timing) on `kit-bevy-host`.

## Play in Bevy

Launch the playable desktop game (mounts `packs/base` when imported, otherwise
falls back cleanly to `packs/sandbox`):

```sh
cargo run -p audible-client
```

Controls: Arrow keys (D-pad), `X` (`A` — select / hike / pass / burst / tackle),
`Z` (`B` — back / cycle receiver / dive / switch defender), `Enter` (`Start`),
`Right Shift` (`Select`), `F1` (controls), `F2` (video & RP2A03 audio options),
`F4` (cycle RP2A03 analog filter), `F11` (fullscreen), `Ctrl+Q` (quit).

Run the headless end-to-end smoke check (mounts the pack, plays through
startup into live football, renders `256×240` NES frames, and synthesizes
RP2A03 stereo audio):

```sh
cargo run -p audible-client -- smoke
```

## Check input and display timing

Run the startup clock with synthetic save data. No cartridge or graphics
device is needed for the default mode.

```sh
cargo run -p audible-client -- --condition valid --choice 2
```

Choose `initial`, `corrupted` or `valid` for the save condition and a row
from 0 through 3. The command reports input polls and cursor movement
through selection. With a software Vulkan driver such as Mesa lavapipe,
add `--mode gpu` to read the same diagnostic back from a Bevy texture.
The command checks the adapter and compares the pixels with the input
clock's expected state.

Use `--dump-ppm PATH` to save the final 24×16 diagnostic image to a new
file. Its coloured blocks encode the clock and cursor values. The shared
writer requires a filesystem with hard links and reserves filenames
beginning with `.kit-evidence-` for work in progress.

## Import your cartridge

```sh
cargo run --release -p audible-importer --bin audible-import -- path/to/cartridge.nes packs/base
```

The importer checks the US retail image, the league and the decoded
character graphics before publishing a pack. Use a new directory or an
empty directory you own. An existing directory keeps its owner and
permissions. A failed import can leave newly created parent directories.
The [importer notes](docs/ARCHITECTURE.md#importer) describe how files
are staged. Keep `packs/base/` private. It contains data from your
cartridge and is ignored by Git.
[`packs/sandbox/`](packs/README.md) is an original league for building and
modding without a cartridge.

## Build and test

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo deny check licenses sources
```

After a deliberate change, regenerate the committed outputs with
`cargo run -p audible-schema --bin gen-schemas` (`schemas/`) and
`AUDIBLE_BLESS=1 cargo test -p audible-importer --test sandbox_pack the_committed_sandbox`
(`packs/sandbox/`); their freshness tests fail until you do.
