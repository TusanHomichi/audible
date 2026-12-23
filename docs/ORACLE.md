# Out-of-Tree NES Oracle Contract

> **Clean-room boundary:** Reference NES emulators (such as `jgenesis` or a
> secondary cycle-accurate NES emulator) and user-supplied cartridges live
> strictly **outside** this repository. `audible-verify` defines pure-Rust,
> MIT-licensed lockstep verification routines over `kit-oracle` traits so any
> local adapter can prove 1:1 parity without importing emulator crates or ROM
> bytes into Audible.

---

## 1. Required Adapter Traits

Implement these traits in your local out-of-tree oracle workspace on a wrapper
around your NES emulator (e.g., `jgenesis` NES core):

| Layer verified | `kit-oracle` / `audible-verify` trait | `audible-verify` entrypoint |
| --- | --- | --- |
| Startup clock, pad edges, main-menu cursor | `WorkRam<Input = Pad>` | `audible_verify::verify` / `verify_candidate` |
| PPU hardware state (nametables, attrs, palette RAM, OAM, scroll, MMC3 CHR slots & IRQ bands) | `VideoInspect<State = PpuSnapshot>` | `audible_verify::ppu::verify_ppu_state` |
| Palette-independent pixel equality (6-bit `0x00..=0x3F` 2C02 indices) | `audible_verify::ppu::IndexedVideo` | `audible_verify::ppu::verify_indexed_frames` |
| Full RGB24 pixel equality + `FrameReceipt` SHA-256 | `Video` | `audible_verify::ppu::verify_video_frames` |
| Single-pass PPU + indexed + RGB24 verification | `VideoInspect + IndexedVideo + Video` | `audible_verify::session::verify_session_visuals` |
| RP2A03 `$4000..=$4017` audio register write log | `EventTrace<Filter = ApuTraceFilter, Event = ApuWrite>` | `audible_verify::audio::verify_apu_trace` |
| 8 KiB battery-backed SRAM (`$6000..=$7FFF`) | `SaveRam` | `audible_verify::save::verify_save_ram` |
| Deterministic fixture-seeded micro-scenarios | `PatchRam` | `audible_verify::scenario::verify_patched_scenario` |

---

## 2. Frame Boundary & Hardware Normalization Rules

To avoid false positives when comparing an emulator against Audible:

1. **Boundary identity:** Set `Identity { producer: "jgenesis-nes@<rev>", boundary: "vblank-end" }` (or the exact point immediately after NMI handler completion) and advance exactly one NTSC frame per `advance(&pad)` call.
2. **Controller mapping:** Pass `audible_core::Pad` (MSB-first serial order: A = bit 7, Right = bit 0) directly to Player 1 controller latches; never mutate controller state outside `advance`.
3. **6-bit 2C02 color indices (`IndexedVideo`):** Capture the raw 6-bit 2C02 palette index (`0x00..=0x3F`) emitted per pixel *before* NTSC RGB lookup. When checking `Video` (`Rgb24`), pass the exact same 64-entry master palette to both the emulator and `GameSessionCandidate::with_palette`.
4. **MMC3 scanline splits (`PpuSnapshot::bands`):** Record each mid-frame `$2000` / `$2005` / `$2006` / MMC3 `$8000-$8001` CHR bank change triggered by the scanline IRQ as a `ScanlineBand { start_y, chr_slots, scroll_x, scroll_y, ppu_ctrl }`.
5. **OAM comparison mode:** Use `OamCompareMode::ExactSlots` for static menus and `OamCompareMode::VisibleCanonical` when verifying on-field frames whose OAM sprite-cycling order differs from the cartridge's flicker rotation.
6. **APU bus tap (`EventTrace`):** Record CPU writes to `$4000..=$4013`, `$4015`, and `$4017` in execution order per frame; exclude `$4014` (OAM DMA) and `$4016` (controller strobe). Use `ApuTraceFilter::WithoutFrameCounter` when comparing a standalone `.nsf` driver against a full ROM whose NMI writes `$4017`.

---

## 3. Local Cartridge Checks

Run the local-only static and NSF checks against your own US retail cartridge
(never committed, never quoted in issues or logs):

```sh
AUDIBLE_ROM=/path/to/cartridge.nes \
  cargo test -p audible-importer --test retail_rom -- --ignored
```

This verifies:
- Every encoded league PRG byte and all 128 KiB of CHR match the cartridge byte-for-byte.
- Every extracted `retail/presentation.json` field and `audio/soundtrack.nsf` PRG byte matches the cartridge.
- All 69 extracted tracks in `audio/soundtrack.nsf` execute `INIT` and 30 `PLAY` frames within cycle budgets and emit valid RP2A03 register writes.
- `pack::write_verified` mounts and reads back the full base pack identically.

---

## 4. Cross-Emulator Sanity Check

Before trusting a newly captured oracle expectation (especially around MMC3 A12
IRQ scanline timing, DMC DMA steals, or power-on RAM state), run the same input
tape through a second independent cycle-accurate NES emulator (for example,
Mesen2 headless) and verify agreement via `audible_verify::scenario::cross_check_oracles`.
Only traces where both emulators agree on RAM, PPU snapshots, indexed frame
digests, and APU register logs should be promoted to parity targets.
