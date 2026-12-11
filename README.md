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
- `audible-core` *(M2)* — Bevy-free deterministic 60Hz simulation verified against an out-of-tree NES oracle.
- `audible-client` *(M3)* — Bevy native frontend integrated with the shared launcher/settings/mod shell.

## Import your cartridge

```sh
cargo run --release -p audible-importer --bin audible-import -- path/to/cartridge.nes packs/base
```

The importer accepts only the US retail image, never overwrites an existing
pack, and checks what it wrote through the kit before moving it into place, so
a failed import leaves nothing behind to block a retry. `packs/base/`
is derived from your cartridge: it is ignored by Git and must not be shared.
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
