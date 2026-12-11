# Audible — Architecture & Milestone Plan

> An independent, MIT-licensed, 100% Rust + Bevy clean-room engine targeting
> *Tecmo Super Bowl* (US NES, user-supplied ROM required), built on `reborn-kit`
> from day one. Not affiliated with or endorsed by Koei Tecmo, the NFL, or the NFLPA.

---

## 1. Design Principles

1. **Clean-Room & Zero Copyrighted Assets**
   - Zero ROM bytes, extracted graphics/audio/data, disassembly dumps, or third-party trademarks in code, crate names, binaries, or tracked files.
   - Clean-room implementation using documented cartridge data facts only; never copy code from unlicensed third-party tools or disassemblies.
   - Users supply their own legally obtained US NES iNES ROM (`PRG` + `CHR` verified by SHA-256).
2. **Built on `reborn-kit` from Day 1**
   - `audible-schema` expresses team rosters, stats, playbooks, season calendars, leaderboards, and palette/graphics tables through `reborn-kit` (`kit-pack`) seams instead of duplicating patch, resolver, schema, or settings logic.
3. **Deterministic Bevy-Free Core (`audible-core`)**
   - All 60Hz game physics, play execution, clock, season state, and RNG stay pure Rust and deterministically verifiable against an out-of-tree dev-only NES oracle.

---

## 2. Milestones

- **M0 — Repository & Clean-Room Scaffold** *(current)*: workspace layout, Nix flake + CI workflows, documentation, and placeholder `audible-schema` crate.
- **M1 — `audible-schema` & `audible-importer`**: US NES ROM verification, MMC3/PRG/CHR decoding, full base-pack extraction (`packs/base/` locally, `packs/sandbox/` original MIT content in repo), and `reborn-kit` table specs + schema generation.
- **M2 — `audible-core` Simulation & NES Oracle Parity**: Bevy-free 60Hz play/season simulation cross-checked against an out-of-tree dev-only NES emulator oracle.
- **M3 — `audible-client` Bevy Frontend**: native rendering, audio, input, settings, and mod manager using the shared Bevy shell.
