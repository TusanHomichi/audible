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

- `audible-schema` — content pack schema descriptors, identifiers, and mod tables built on `reborn-kit`.
- `audible-importer` *(M1)* — pure-Rust US NES ROM verifier and base-pack extractor.
- `audible-core` *(M2)* — Bevy-free deterministic 60Hz simulation verified against an out-of-tree NES oracle.
- `audible-client` *(M3)* — Bevy native frontend integrated with the shared launcher/settings/mod shell.

## Build and test

Inside `nix develop`:

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
nix flake check
```
