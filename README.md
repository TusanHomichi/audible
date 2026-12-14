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

- `audible-schema` — the pack documents, their `reborn-kit` type model, rules and generated [schemas](schemas).
- `audible-importer` — pure-Rust US NES ROM verifier and base-pack extractor.
- `audible-core` *(M2, in progress)* — [input timing from power-on through the first menu selection](docs/ARCHITECTURE.md#4-core-simulation-m2) in dependency-free Rust.
- `audible-verify` *(M2, in progress)* — [`kit-oracle` lockstep verification library](docs/ARCHITECTURE.md#verification) for `audible-core` over caller-supplied reference adapters.
- `audible-client` *(M3)* — Bevy native frontend integrated with the shared launcher/settings/mod shell.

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

Inside `nix develop`:

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo deny check licenses sources
nix flake check
```

After a deliberate change, regenerate the committed outputs with
`cargo run -p audible-schema --bin gen-schemas` (`schemas/`) and
`AUDIBLE_BLESS=1 cargo test -p audible-importer --test sandbox_pack the_committed_sandbox`
(`packs/sandbox/`); their freshness tests fail until you do.
