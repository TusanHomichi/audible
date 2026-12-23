//! Clean-room extractors for local-only retail presentation and hardware audio
//! assets from a user-supplied US retail cartridge into `packs/base/`.
//!
//! Nothing extracted here is committed to the repository; `audible-import`
//! decodes these documented cartridge tables from the user's ROM so that an
//! unmodified `packs/base/` renders 1:1 through `audible-core::Ppu2C02` and
//! plays the authentic soundtrack through `rp2a03::NsfPlayer`.

use serde_json::{Value, json};

/// Relative pack path of the extracted retail `.nsf` soundtrack.
pub const RETAIL_NSF_PATH: &str = "audio/soundtrack.nsf";
/// Relative pack path of the extracted retail presentation descriptor.
pub const RETAIL_PRESENTATION_PATH: &str = "retail/presentation.json";

/// Extracts a self-contained bankswitched `.nsf` (69 tracks: SFX + Bank 28/29
/// songs + Bank 31 DMC samples) directly from the user's PRG ROM banks 27, 28,
/// 29, and 31.
///
/// # Errors
///
/// Returns an error if `prg` is shorter than 256 KiB or does not match the
/// documented Bank 27 MMC3 bank-switch sites.
pub fn extract_nsf(prg: &[u8]) -> Result<Vec<u8>, String> {
    if prg.len() < 0x40000 {
        return Err(format!("expected 256 KiB PRG, found {} bytes", prg.len()));
    }
    let mut b27 = prg[0x36000..0x38000].to_vec();
    let b28 = &prg[0x38000..0x3A000];
    let b29 = &prg[0x3A000..0x3C000];
    let b31 = &prg[0x3E000..0x40000];

    // Verify exact documented MMC3 bank-switch opcodes in Bank 27 before patching
    // the local NSF copy to use standard NSF `$5FFA`/`$5FFB` bank switching.
    if b27[0x3F..0x42] != [0x8D, 0x00, 0x80]
        || b27[0x4C..0x4F] != [0x8C, 0x01, 0x80]
        || b27[0x58..0x5B] != [0x8C, 0x01, 0x80]
        || b27[0x63..0x66] != [0x8C, 0x01, 0x80]
    {
        return Err(
            "Bank 27 audio driver layout did not match documented US retail ROM".to_owned(),
        );
    }

    // Replace `STA $8000` with NOPs and the 3 `STY $8001` writes with `JSR $C020`.
    b27[0x3F..0x42].copy_from_slice(&[0xEA, 0xEA, 0xEA]);
    for off in [0x4Cusize, 0x58, 0x63] {
        b27[off..off + 3].copy_from_slice(&[0x20, 0x20, 0xC0]);
    }

    // 4 KiB NSF bank 8 mapped at `$C000..$CFFF`:
    // - `$C000`: NSF INIT(A = 0-based track index) -> sets `$0700 = A + 1`, clears init flags,
    //   selects default data bank 28 (`$5FFA = 2`, `$5FFB = 3`).
    // - `$C020`: bank-switch helper converting `Y == $1D` -> NSF banks `(4, 5)` else `(2, 3)`.
    let stub = build_nsf_stub();

    let hdr = build_nsf_header();

    let mut out = Vec::with_capacity(128 + b27.len() + b28.len() + b29.len() + b31.len() + 4096);
    out.extend_from_slice(&hdr);
    out.extend_from_slice(&b27);
    out.extend_from_slice(b28);
    out.extend_from_slice(b29);
    out.extend_from_slice(b31);
    out.extend_from_slice(&stub);
    Ok(out)
}

/// Builds the exact 128-byte NESM v1 header for the extracted retail `.nsf`.
fn build_nsf_header() -> [u8; 128] {
    let mut hdr = [0u8; 128];
    hdr[0..5].copy_from_slice(&[b'N', b'E', b'S', b'M', 0x1A]);
    hdr[5] = 1; // version
    hdr[6] = 69; // total tracks (IDs 1..=69)
    hdr[7] = 33; // default starting track
    hdr[8..10].copy_from_slice(&0x8000u16.to_le_bytes()); // LOAD
    hdr[10..12].copy_from_slice(&0xC000u16.to_le_bytes()); // INIT
    hdr[12..14].copy_from_slice(&0x8000u16.to_le_bytes()); // PLAY
    hdr[0x0E..0x15].copy_from_slice(b"Audible");
    hdr[0x6E..0x70].copy_from_slice(&16639u16.to_le_bytes()); // NTSC 60.0988 Hz
    hdr[0x70..0x78].copy_from_slice(&[0, 1, 2, 3, 8, 8, 6, 7]); // initial 4KiB bank map
    hdr[0x78..0x7A].copy_from_slice(&19997u16.to_le_bytes()); // PAL
    hdr[0x7A] = 0; // NTSC
    hdr[0x7B] = 0; // no expansion chips
    hdr
}

/// Builds the 4 KiB NSF bank 8 stub mapped at `$C000..$CFFF` (`INIT` + bank-switch helper).
fn build_nsf_stub() -> Vec<u8> {
    let mut stub = vec![0u8; 4096];
    const INIT_CODE: &[u8] = &[
        0x18, 0x69, 0x01, // CLC; ADC #$01
        0x8D, 0x00, 0x07, // STA $0700
        0xA9, 0x00, // LDA #$00
        0x8D, 0xF4, 0x07, // STA $07F4
        0x8D, 0xF2, 0x07, // STA $07F2
        0x8D, 0xF3, 0x07, // STA $07F3
        0xA9, 0x1C, // LDA #$1C
        0x8D, 0xF1, 0x07, // STA $07F1
        0xA9, 0x02, 0x8D, 0xFA, 0x5F, // LDA #$02; STA $5FFA
        0xA9, 0x03, 0x8D, 0xFB, 0x5F, // LDA #$03; STA $5FFB
        0x60, // RTS
    ];
    const SWITCH_CODE: &[u8] = &[
        0x48, // PHA
        0xC0, 0x1D, // CPY #$1D
        0xF0, 0x0C, // BEQ +12
        0xA9, 0x02, 0x8D, 0xFA, 0x5F, // LDA #$02; STA $5FFA
        0xA9, 0x03, 0x8D, 0xFB, 0x5F, // LDA #$03; STA $5FFB
        0x68, 0x60, // PLA; RTS
        0xA9, 0x04, 0x8D, 0xFA, 0x5F, // LDA #$04; STA $5FFA
        0xA9, 0x05, 0x8D, 0xFB, 0x5F, // LDA #$05; STA $5FFB
        0x68, 0x60, // PLA; RTS
    ];
    stub[..INIT_CODE.len()].copy_from_slice(INIT_CODE);
    stub[0x20..0x20 + SWITCH_CODE.len()].copy_from_slice(SWITCH_CODE);
    stub
}

fn read_u16_le(prg: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([prg[off], prg[off + 1]])
}

fn read_bank15_table(prg: &[u8], ptr_off: usize, count: usize) -> Result<Vec<String>, String> {
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let start = read_u16_le(prg, ptr_off + i * 2);
        let end = read_u16_le(prg, ptr_off + (i + 1) * 2);
        if start < 0xA000 || end < start || end > 0xBFFF {
            return Err(format!(
                "invalid Bank 15 string pointer range ${start:04X}..${end:04X}"
            ));
        }
        let s = 0x1E000 + usize::from(start - 0xA000);
        let e = 0x1E000 + usize::from(end - 0xA000);
        let text: String = prg[s..e]
            .iter()
            .map(|&b| {
                if (0x20..0x7F).contains(&b) {
                    b as char
                } else {
                    ' '
                }
            })
            .collect();
        out.push(text.trim_end().to_owned());
    }
    Ok(out)
}

fn read_ascii(prg: &[u8], off: usize, len: usize) -> String {
    prg[off..off + len]
        .iter()
        .map(|&b| {
            if (0x20..0x7F).contains(&b) {
                b as char
            } else {
                ' '
            }
        })
        .collect()
}

/// Extracts all retail screen text, team names, 2×2 big-font tile lookup,
/// 2C02 palettes, menu shield OAM grid, 28 team helmets + overlays, and
/// stadium metatiles directly from the user's PRG ROM into JSON.
///
/// # Errors
///
/// Returns an error if `prg` is shorter than 256 KiB or any documented pointer
/// table is malformed.
pub fn extract_retail_presentation(prg: &[u8]) -> Result<Value, String> {
    if prg.len() < 0x40000 {
        return Err(format!("expected 256 KiB PRG, found {} bytes", prg.len()));
    }

    // 1. Bank 15 team abbreviations (30), cities (28), mascots (30)
    let team_abbrs = read_bank15_table(prg, 0x1FC00, 30)?;
    let team_cities = read_bank15_table(prg, 0x1FC40, 28)?;
    let team_mascots = read_bank15_table(prg, 0x1FC80, 30)?;

    // 2. Bank 30 2x2 big font tile lookup table ($D981 top, $D9F7 bottom)
    let big_font_top: Vec<u8> = prg[0x3D981..0x3DA01].to_vec();
    let big_font_bot: Vec<u8> = prg[0x3D9F7..0x3DA77].to_vec();

    // 3. Exact retail 2C02 palettes from Bank 13 & Bank 22
    let palettes = json!({
        "title_bg": prg[0x1A200..0x1A210].to_vec(),
        "menu_bg": prg[0x1A130..0x1A140].to_vec(),
        "menu_sp": prg[0x1A840..0x1A850].to_vec(),
        "team_select_bg": prg[0x1A140..0x1A150].to_vec(),
        "team_select_sp": prg[0x1A830..0x1A840].to_vec(),
        "coin_toss_bg": prg[0x1A000..0x1A010].to_vec(),
        "field_bg": prg[0x2C409..0x2C419].to_vec(),
        "playbook_bg": prg[0x1A0F0..0x1A100].to_vec(),
        "playbook_sp": prg[0x1A610..0x1A620].to_vec(),
    });

    // 4. Bank 17 Menu Shield 10x7 OAM `(attr, tile)` grid (0x23EC9..0x23F55)
    let mut menu_shield_oam = Vec::with_capacity(70);
    for i in 0..70usize {
        let base = 0x23EC9 + i * 2;
        menu_shield_oam.push([prg[base], prg[base + 1]]);
    }

    // 5. Bank 17 28-team helmet tile table (0x23BB6, 5 bytes/team: tl, tr, bl, br, flags)
    //    `flags & 3` = 2-bit BG palette; `flags >> 2` = 1-based OAM overlay list in 0x23C42..0x23C51.
    let mut team_helmets = Vec::with_capacity(28);
    for t in 0..28usize {
        let base = 0x23BB6 + t * 5;
        let flags = prg[base + 4];
        let bg_pal = flags & 0x03;
        let ov_idx = usize::from(flags >> 2);
        let mut overlays = Vec::new();
        if (1..=14).contains(&ov_idx) {
            let start = usize::from(prg[0x23C42 + ov_idx - 1]);
            let end = usize::from(prg[0x23C42 + ov_idx]);
            if end >= start && 0x23C51 + end <= prg.len() {
                for &chunk in prg[0x23C51 + start..0x23C51 + end].as_chunks::<4>().0 {
                    overlays.push(chunk);
                }
            }
        }
        team_helmets.push(json!({
            "tiles": [prg[base], prg[base + 1], prg[base + 2], prg[base + 3]],
            "bg_pal": bg_pal,
            "overlays": overlays,
        }));
    }

    // 6. Exact retail text decoded directly from Bank 6 (Title) and Bank 15 (Menus)
    let title_start_bytes: Vec<u8> = prg[0x0C4AD..0x0C4BF].to_vec();
    let title_copyright = read_ascii(prg, 0x0C4C1, 23);
    let title_licensee = read_ascii(prg, 0x0C4D9, 24);
    let title_licensed_by = read_ascii(prg, 0x0C4F3, 11);

    // 6b. Bank 11 Title screen 4x4 metatile logo blocks (15 x 17B: [attr, 16 tiles])
    let mut title_logo_blocks = Vec::with_capacity(15);
    for b in 0..15usize {
        let off = 0x16462 + b * 17;
        title_logo_blocks.push(json!({
            "attr": prg[off],
            "tiles": prg[off + 1..off + 17].to_vec(),
        }));
    }

    let menu_brand = read_ascii(prg, 0x1E0E8, 5);
    let menu_subtitle = read_ascii(prg, 0x1E0EF, 10);
    let menu_header_attrs: Vec<u8> = prg[0x1E153..0x1E156].to_vec();
    let menu_box_header = read_ascii(prg, 0x1E118, 8);
    let main_menu_rows = vec![
        read_ascii(prg, 0x1E122, 9),
        read_ascii(prg, 0x1E12D, 11),
        read_ascii(prg, 0x1E13A, 8),
        read_ascii(prg, 0x1E144, 9),
    ];
    let preseason_modes: Vec<String> = (0..6usize)
        .map(|i| read_ascii(prg, 0x1E172 + i * 0x1A, 10))
        .collect();
    let team_select_left = read_ascii(prg, 0x1E216, 9);
    let team_select_right = read_ascii(prg, 0x1E221, 11);
    let conf1_banner: Vec<u8> = prg[0x1E25D..0x1E268].to_vec();
    let conf2_banner: Vec<u8> = prg[0x1E26A..0x1E275].to_vec();

    // 7. Bank 10 Stadium 4x4 metatiles (10 x 17-byte blocks: [attr, 16 tiles]):
    //    [0]=sky, [1]=small cloud+roof, [2]=sky+roof, [3]=scoreboard left, [4]=scoreboard right,
    //    [5]=bleacher A, [6]=bleacher B, [7]=mid cloud, [8]=big cloud left, [9]=big cloud right.
    let mut stadium_blocks = Vec::with_capacity(10);
    for blk_idx in [1usize, 6, 7, 10, 11, 15, 16, 50, 53, 55] {
        let off = 0x14000 + blk_idx * 17;
        stadium_blocks.push(json!({
            "attr": prg[off],
            "tiles": prg[off + 1..off + 17].to_vec(),
        }));
    }

    // 8. Bank 22 50-yard midfield strip (6 x 17-byte blocks: [attr, 16 tiles 4x4])
    let mut midfield_50_blocks = Vec::with_capacity(6);
    for b in 0..6usize {
        let off = 0x2CA7B + b * 17;
        midfield_50_blocks.push(json!({
            "attr": prg[off],
            "tiles": prg[off + 1..off + 17].to_vec(),
        }));
    }

    Ok(json!({
        "team_abbrs": team_abbrs,
        "team_cities": team_cities,
        "team_mascots": team_mascots,
        "big_font_top": big_font_top,
        "big_font_bot": big_font_bot,
        "palettes": palettes,
        "menu_shield_oam": menu_shield_oam,
        "team_helmets": team_helmets,
        "title_start_bytes": title_start_bytes,
        "title_copyright": title_copyright,
        "title_licensee": title_licensee,
        "title_licensed_by": title_licensed_by,
        "title_logo_blocks": title_logo_blocks,
        "menu_brand": menu_brand,
        "menu_subtitle": menu_subtitle,
        "menu_header_attrs": menu_header_attrs,
        "menu_box_header": menu_box_header,
        "main_menu_rows": main_menu_rows,
        "preseason_modes": preseason_modes,
        "team_select_left": team_select_left,
        "team_select_right": team_select_right,
        "conf1_banner": conf1_banner,
        "conf2_banner": conf2_banner,
        "stadium_blocks": stadium_blocks,
        "midfield_50_blocks": midfield_50_blocks,
        "nsf_tracks": {
            "title": 32,
            "menu": 32,
            "play_call": 29,
            "on_field": 32,
            "touchdown": 38,
            "turnover": 42,
            "halftime": 45,
            "post_game": 60,
        }
    }))
}

/// Extracts all local-only retail pack files (`audio/soundtrack.nsf` and
/// `retail/presentation.json`) from a verified retail cartridge's `prg`.
///
/// # Errors
///
/// Returns an error if NSF or presentation extraction fails.
pub fn extract_pack_files(prg: &[u8]) -> Result<Vec<(String, Vec<u8>)>, String> {
    let nsf = extract_nsf(prg)?;
    let pres = extract_retail_presentation(prg)?;
    verify_extracted_nsf(prg, &nsf)?;
    verify_extracted_presentation(prg, &pres)?;
    let mut pres_bytes = serde_json::to_string_pretty(&pres)
        .map_err(|e| e.to_string())?
        .into_bytes();
    pres_bytes.push(b'\n');
    Ok(vec![
        (RETAIL_NSF_PATH.to_owned(), nsf),
        (RETAIL_PRESENTATION_PATH.to_owned(), pres_bytes),
    ])
}

/// Verifies every byte of an extracted `.nsf` against `prg` (header, unpatched
/// Bank 27 bytes, exact 4 patched MMC3 bankswitch sites, Banks 28/29/31, and
/// the 4 KiB bankswitch stub).
///
/// Returns the number of unmodified PRG ROM bytes verified identically against
/// `prg`.
///
/// # Errors
///
/// Returns a diagnostic naming the first mismatched region or byte offset.
pub fn verify_extracted_nsf(prg: &[u8], nsf: &[u8]) -> Result<usize, String> {
    if prg.len() < 0x40000 {
        return Err(format!("expected 256 KiB PRG, found {} bytes", prg.len()));
    }
    let expected_len = 128 + 4 * 0x2000 + 4096;
    if nsf.len() != expected_len {
        return Err(format!(
            "expected {expected_len}-byte extracted NSF, found {} bytes",
            nsf.len()
        ));
    }
    let expected_hdr = build_nsf_header();
    if let Some(idx) = nsf[..128]
        .iter()
        .zip(&expected_hdr)
        .position(|(a, b)| a != b)
    {
        return Err(format!("extracted NSF header mismatch at offset {idx:#x}"));
    }

    let b27_nsf = &nsf[128..128 + 0x2000];
    let b27_prg = &prg[0x36000..0x38000];
    let patched_ranges = [0x3F..0x42usize, 0x4C..0x4F, 0x58..0x5B, 0x63..0x66];
    let mut verified_prg_bytes = 0usize;
    for i in 0..0x2000usize {
        if patched_ranges.iter().any(|r| r.contains(&i)) {
            continue;
        }
        if b27_nsf[i] != b27_prg[i] {
            return Err(format!("NSF Bank 27 byte mismatch at offset {i:#x}"));
        }
        verified_prg_bytes += 1;
    }
    if b27_nsf[0x3F..0x42] != [0xEA, 0xEA, 0xEA]
        || b27_nsf[0x4C..0x4F] != [0x20, 0x20, 0xC0]
        || b27_nsf[0x58..0x5B] != [0x20, 0x20, 0xC0]
        || b27_nsf[0x63..0x66] != [0x20, 0x20, 0xC0]
    {
        return Err("NSF Bank 27 bankswitch patch sites did not match expected opcodes".to_owned());
    }

    for (name, nsf_off, prg_off) in [
        ("Bank 28", 128 + 0x2000usize, 0x38000usize),
        ("Bank 29", 128 + 0x4000, 0x3A000),
        ("Bank 31", 128 + 0x6000, 0x3E000),
    ] {
        let got = &nsf[nsf_off..nsf_off + 0x2000];
        let want = &prg[prg_off..prg_off + 0x2000];
        if let Some(idx) = got.iter().zip(want).position(|(a, b)| a != b) {
            return Err(format!("NSF {name} byte mismatch at offset {idx:#x}"));
        }
        verified_prg_bytes += 0x2000;
    }

    let stub_off = 128 + 4 * 0x2000;
    let expected_stub = build_nsf_stub();
    if let Some(idx) = nsf[stub_off..stub_off + 4096]
        .iter()
        .zip(&expected_stub)
        .position(|(a, b)| a != b)
    {
        return Err(format!(
            "extracted NSF stub bank mismatch at offset {idx:#x}"
        ));
    }

    Ok(verified_prg_bytes)
}

/// Verifies every extracted field of `retail/presentation.json` against its
/// documented source bytes in `prg`.
///
/// Returns the total count of PRG bytes checked across all presentation tables.
///
/// # Errors
///
/// Returns a diagnostic naming the first mismatched field.
pub fn verify_extracted_presentation(prg: &[u8], pres: &Value) -> Result<usize, String> {
    let expected = extract_retail_presentation(prg)?;
    if pres != &expected {
        if let (Some(got_obj), Some(want_obj)) = (pres.as_object(), expected.as_object()) {
            for (key, want_val) in want_obj {
                if got_obj.get(key) != Some(want_val) {
                    return Err(format!(
                        "retail/presentation.json field `{key}` differs from cartridge PRG"
                    ));
                }
            }
            for key in got_obj.keys() {
                if !want_obj.contains_key(key) {
                    return Err(format!(
                        "retail/presentation.json contains unexpected field `{key}`"
                    ));
                }
            }
        }
        return Err("retail/presentation.json differs from cartridge PRG".to_owned());
    }

    // Count verified PRG bytes covered by `extract_retail_presentation`.
    let mut verified = 0usize;
    // Big font top/bot (2 × 128), 9 palettes (9 × 16), menu shield OAM (70 × 2).
    verified += 128 + 128 + 9 * 16 + 70 * 2;
    // 28 team helmets (5 bytes each) + overlay bytes.
    verified += 28 * 5;
    if let Some(helmets) = expected["team_helmets"].as_array() {
        for h in helmets {
            if let Some(ovs) = h["overlays"].as_array() {
                verified += ovs.len() * 4;
            }
        }
    }
    // Title text + 15 logo blocks + menu text/headers + 10 stadium blocks + 6 midfield blocks.
    verified += 18 + 23 + 24 + 11 + 15 * 17;
    verified += 5 + 10 + 3 + 8 + (9 + 11 + 8 + 9) + 6 * 10 + 9 + 11 + 11 + 11;
    verified += 10 * 17 + 6 * 17;
    // Bank 15 team string tables (pointer tables + string bytes).
    for (key, ptr_count) in [
        ("team_abbrs", 31usize),
        ("team_cities", 29),
        ("team_mascots", 31),
    ] {
        verified += ptr_count * 2;
        if let Some(arr) = expected[key].as_array() {
            verified += arr
                .iter()
                .filter_map(Value::as_str)
                .map(str::len)
                .sum::<usize>();
        }
    }
    Ok(verified)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Builds a clean-room synthetic 256 KiB PRG satisfying the documented
    /// pointer table and Bank 27 bank-switch opcode invariants.
    fn synthetic_prg() -> Vec<u8> {
        let mut prg = vec![0x20u8; 0x40000];

        // Fill Banks 27, 28, 29, 31 with deterministic non-trivial patterns.
        for (i, b) in prg[0x36000..0x3C000].iter_mut().enumerate() {
            *b = (i as u8).wrapping_mul(31).wrapping_add(7);
        }
        for (i, b) in prg[0x3E000..0x40000].iter_mut().enumerate() {
            *b = (i as u8).wrapping_mul(17).wrapping_add(3);
        }
        // Place documented MMC3 bank-switch opcodes in Bank 27.
        prg[0x3603F..0x36042].copy_from_slice(&[0x8D, 0x00, 0x80]);
        prg[0x3604C..0x3604F].copy_from_slice(&[0x8C, 0x01, 0x80]);
        prg[0x36058..0x3605B].copy_from_slice(&[0x8C, 0x01, 0x80]);
        prg[0x36063..0x36066].copy_from_slice(&[0x8C, 0x01, 0x80]);

        // Populate valid Bank 15 string pointer tables (30 abbrs, 28 cities, 30 mascots).
        let mut cursor = 0xA400u16;
        let write_table =
            |prg: &mut [u8], ptr_off: usize, count: usize, prefix: &[u8], cur: &mut u16| {
                for i in 0..count {
                    prg[ptr_off + i * 2..ptr_off + i * 2 + 2].copy_from_slice(&cur.to_le_bytes());
                    let dst = 0x1E000 + usize::from(*cur - 0xA000);
                    prg[dst..dst + prefix.len()].copy_from_slice(prefix);
                    prg[dst + prefix.len()] = b'A' + (i as u8 % 26);
                    *cur += (prefix.len() + 1) as u16;
                }
                prg[ptr_off + count * 2..ptr_off + count * 2 + 2]
                    .copy_from_slice(&cur.to_le_bytes());
            };
        write_table(&mut prg, 0x1FC00, 30, b"AB", &mut cursor);
        write_table(&mut prg, 0x1FC40, 28, b"CITY", &mut cursor);
        write_table(&mut prg, 0x1FC80, 30, b"CLUB", &mut cursor);

        // Zero helmet overlay flags so overlay pointer ranges stay clean.
        for t in 0..28usize {
            let base = 0x23BB6 + t * 5;
            prg[base..base + 5].copy_from_slice(&[1, 2, 3, 4, (t as u8) & 3]);
        }
        prg
    }

    #[test]
    fn extract_and_verify_retail_assets_round_trip_and_catch_single_byte_mutations() {
        let prg = synthetic_prg();
        let nsf = extract_nsf(&prg).expect("extract synthetic NSF");
        let pres = extract_retail_presentation(&prg).expect("extract synthetic presentation");

        let nsf_bytes = verify_extracted_nsf(&prg, &nsf).expect("NSF verifies");
        // 4 × 8 KiB banks minus 12 patched bytes in Bank 27.
        assert_eq!(nsf_bytes, 4 * 0x2000 - 12);

        let pres_bytes = verify_extracted_presentation(&prg, &pres).expect("presentation verifies");
        assert!(pres_bytes > 1000);

        // Verify concrete independent expectations on decoded synthetic fields (not just self-equality).
        assert_eq!(pres["team_abbrs"][0], "ABA");
        assert_eq!(pres["team_cities"][0], "CITYA");
        assert_eq!(pres["team_mascots"][0], "CLUBA");
        assert_eq!(pres["team_helmets"][0]["tiles"], json!([1, 2, 3, 4]));
        assert_eq!(pres["nsf_tracks"]["play_call"], 29);
        assert_eq!(pres["nsf_tracks"]["on_field"], 32);

        // Negative control 1: flip 1 byte in Bank 28 of NSF -> fails with redacted Bank 28 diagnostic.
        let mut bad_nsf = nsf.clone();
        bad_nsf[128 + 0x2000 + 42] ^= 0xFF;
        let err = verify_extracted_nsf(&prg, &bad_nsf).expect_err("corrupted Bank 28 must fail");
        assert!(err.contains("Bank 28"), "unexpected error: {err}");
        assert!(
            !err.contains("expected"),
            "diagnostic must not leak cartridge byte values: {err}"
        );

        // Negative control 2: flip 1 unpatched byte in Bank 27 of NSF -> fails with redacted diagnostic.
        let mut bad_b27 = nsf.clone();
        bad_b27[128 + 0x100] ^= 0x01;
        let err = verify_extracted_nsf(&prg, &bad_b27).expect_err("corrupted Bank 27 must fail");
        assert!(err.contains("Bank 27"), "unexpected error: {err}");
        assert!(!err.contains("expected"), "must not leak bytes: {err}");

        // Negative control 3: corrupt NSF header bank map -> caught by full-header check.
        let mut bad_hdr = nsf.clone();
        bad_hdr[0x74] ^= 0x01;
        let err = verify_extracted_nsf(&prg, &bad_hdr).expect_err("corrupted header must fail");
        assert!(err.contains("header"), "unexpected error: {err}");

        // Negative control 4: corrupt 4 KiB stub bank -> caught by full-stub check.
        let mut bad_stub = nsf;
        bad_stub[128 + 4 * 0x2000 + 0x25] ^= 0xFF;
        let err = verify_extracted_nsf(&prg, &bad_stub).expect_err("corrupted stub must fail");
        assert!(err.contains("stub"), "unexpected error: {err}");

        // Negative control 5: mutate 1 byte in presentation palettes -> fails naming `palettes`.
        let mut bad_pres = pres;
        bad_pres["palettes"]["title_bg"][0] = json!(0x3F);
        let err = verify_extracted_presentation(&prg, &bad_pres)
            .expect_err("corrupted palette must fail");
        assert!(err.contains("palettes"), "unexpected error: {err}");
    }
}
