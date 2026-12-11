# Agent guide

**Audible** is an MIT-licensed, 100% Rust + Bevy clean-room engine
reimplementation targeting *Tecmo Super Bowl* (US NES, user-supplied ROM
required), built on `reborn-kit` from day one.
[docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) holds the architecture and milestone map.

<!-- house:rules v1 begin. Copied from FieldmouseWorks/burrow house/rules.md, verbatim. Change it there, not here: burrow's house sync rewrites everything between these markers. -->
## House rules

Repo-specific sections add to these and win where they are more specific.

- Fix root causes, not symptoms: avoid shims, silent fallbacks, or untracked half-migrations, and delete replaced paths in the same change.
- Extend existing shared code and docs instead of duplicating them; link to a fact's single home rather than restating it.
- Prefer making mistakes impossible in code, types, tests, or checks over adding more prose rules.
- Report only checks you actually ran and their results; keep local and CI results separate. New checks should be proven to fail on the bug they target.
- Keep going on authorized work without re-asking for what was already asked.
- Never commit secrets, tokens, personal data, or anything listed under this file's `Private` section.
- Use `Closes #N` only when an issue is fully done; otherwise `Refs #N`.

Preferences enforced by CI's house check (if a PR needs an exception, CI will ask for the matching `Why ...:` line in the PR body):
- Rust by default for durable tools, scripts, and services unless the platform picks the language.
- Event-driven over timers/cron; keep code files modular (1,000 non-test lines backstop) and `AGENTS.md` concise as a map (100 own lines backstop).
- No model names in tracked files.

### Commits

Use `area: plain sentence` (lowercase after the colon, no trailing period, no `feat:`/`fix:`). PR titles use the same format. Keep the machine's git identity so commits stay verified.
<!-- house:rules end -->

## Working here

- **Clean-room & MIT only.** Never commit ROM bytes, extracted game assets,
  disassembly files, or third-party trademarks in project, crate, or binary
  names. Nominative compatibility mentions in documentation are allowed
  alongside a non-affiliation disclaimer. Never copy code from unlicensed tools
  or disassemblies (documented cartridge facts only).
- **100% Rust workspace.** Keep the importer, schema, core simulation, audio,
  and Bevy client in Rust on top of `reborn-kit`.
- **Keep `audible-core` Bevy-free.** Game rules, deterministic 60Hz simulation,
  and oracle-verifiable state live outside Bevy.

## Build and test

`nix flake check` is the gate locally and in CI: `rustfmt`, `clippy` on all
targets with `-D warnings`, workspace tests on `rust-toolchain.toml`, secrets
scan, offline `lychee` link check, and `cargo deny` licences and sources.
`packs/sandbox/` and `schemas/` are generated ([README](README.md#build-and-test));
cartridge checks run locally only ([importer](docs/ARCHITECTURE.md#importer)).
Inside `nix develop`:

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

<!-- house:prs v1 begin. Copied from FieldmouseWorks/burrow house/prs.md, verbatim. Change it there, not here: burrow's house sync rewrites everything between these markers. -->
## Pull requests

- One task, one PR: finish the task and open one ready-for-review PR (never draft, no stacks). Pipeline or rule changes land in their own PR first.
- Leave merging to `conaryd`: once review is clean, all threads are resolved, and CI is green, it merges automatically. Answer every finding, push fixes or explain why not, and resolve the thread.
- Nothing repairs a red default branch on its own yet: fix it from `autoland/red-<commit>`, in a PR of its own.
<!-- house:prs end -->

## Code Review Rules

<!-- house:review v1 begin. Copied from FieldmouseWorks/burrow house/review.md, verbatim. Change it there, not here: burrow's house sync rewrites everything between these markers. -->
For reviewers, the review bot included. Flag as P1:

- a change that makes a check pass without fixing the thing it checks
- tests or checks weakened, skipped or deleted to get green
- secrets, tokens or personal data in the diff or the logs it adds
- behavior changed beyond what the PR says it does
<!-- house:review end -->

Also flag as P1:

- any copyrighted ROM data, extracted assets, disassembly dumps, code copied from
  unlicensed references, or third-party trademarks in code/crate/binary names
- `audible-core` taking a dependency on `bevy`

## Private

Never committed, never quoted in issues, PRs, or logs:

- User ROM files, extracted `base` packs, saves, or credentials.
