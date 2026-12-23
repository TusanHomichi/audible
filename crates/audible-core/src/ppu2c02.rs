//! Clean-room hardware-accurate NES 2C02 PPU compositor (`256 x 240`).
//!
//! Renders directly from mounted 128 KiB 2bpp CHR banks (`128 x 1 KiB` MMC3
//! slots), two `32 x 30` tile + 64-byte attribute nametables with vertical
//! mirroring, 32-byte 2C02 palette RAM, 64 hardware OAM sprites (8×8 and 8×16
//! modes with H/V flip and behind-background priority), and MMC3 scanline
//! splits for fixed HUD bars over scrolling playfields.

use crate::ppu::{FrameBuffer, NES_HEIGHT, NES_PALETTE, NES_PIXEL_COUNT, NES_WIDTH};

/// Size of one 1 KiB MMC3 CHR bank in bytes (`64` 2bpp 8×8 tiles).
pub const CHR_1K_BYTES: usize = 1024;

/// Optional mid-frame PPU state override (MMC3 scanline IRQ split).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScanlineBand {
    /// First scanline (inclusive, `0..240`) where this band takes effect.
    pub start_y: u8,
    /// Active 8 × 1 KiB CHR bank slots (`$0000..$1FFF`).
    pub chr_slots: [u8; 8],
    /// Horizontal scroll (`0..512`, spanning nametables 0 and 1).
    pub scroll_x: u16,
    /// Vertical scroll (`0..=255`; `240..=255` emulates 2C02 negative scroll
    /// where `coarse_y` `30..=31` fetches attribute bytes on top scanlines
    /// before wrapping to row `0`).
    pub scroll_y: u8,
    /// `PPUCTRL` override for this band.
    pub ppu_ctrl: u8,
}

/// Complete NES 2C02 PPU hardware state for composing one `256 x 240` frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ppu2C02 {
    /// Active 8 × 1 KiB MMC3 CHR bank indices mapped to PPU `$0000..$1FFF`.
    pub chr_slots: [u8; 8],
    /// `PPUCTRL` (`$2000`): bit 0 = base nametable X, bit 3 = sprite pattern
    /// table (`$0000`/`$1000`), bit 4 = BG pattern table (`$0000`/`$1000`),
    /// bit 5 = 8×16 sprite mode.
    pub ppu_ctrl: u8,
    /// `PPUMASK` (`$2001`): bit 3 = render BG, bit 4 = render sprites.
    pub ppu_mask: u8,
    /// Two 1 KiB nametables (`$2000..$23FF` and `$2400..$27FF`), each 960
    /// tile bytes followed by 64 attribute bytes.
    pub nametables: [[u8; 1024]; 2],
    /// Horizontal scroll (`0..512`, spanning both vertically mirrored nametables).
    pub scroll_x: u16,
    /// Vertical scroll (`0..=255`; `240..=255` emulates 2C02 negative scroll
    /// where `coarse_y` `30..=31` fetches attribute bytes on top scanlines
    /// before wrapping to row `0`).
    pub scroll_y: u8,
    /// 32-byte 2C02 palette RAM (`0..16` BG, `16..32` sprites).
    pub palette_ram: [u8; 32],
    /// 64 hardware OAM sprite entries (`y_minus_1, tile, attr, x`).
    pub oam: [u8; 256],
    /// Optional sorted mid-frame scanline split bands (up to 3).
    pub bands: Vec<ScanlineBand>,
}

impl Default for Ppu2C02 {
    fn default() -> Self {
        Self::new()
    }
}

impl Ppu2C02 {
    /// Creates a blank PPU state with all sprites hidden (`y = 0xFF`).
    #[must_use]
    pub fn new() -> Self {
        let mut oam = [0xFFu8; 256];
        for s in 0..64 {
            oam[s * 4] = 0xFF;
            oam[s * 4 + 1] = 0;
            oam[s * 4 + 2] = 0;
            oam[s * 4 + 3] = 0;
        }
        Self {
            chr_slots: [0, 1, 2, 3, 4, 5, 6, 7],
            ppu_ctrl: 0x88,
            ppu_mask: 0x1E,
            nametables: [[0x20; 1024]; 2],
            scroll_x: 0,
            scroll_y: 0,
            palette_ram: [0x0F; 32],
            oam,
            bands: Vec::new(),
        }
    }

    /// Clears nametable `nt` (`0` or `1`) to `fill_tile` and attribute `0`.
    pub fn clear_nametable(&mut self, nt: usize, fill_tile: u8) {
        let table = &mut self.nametables[nt & 1];
        table[..960].fill(fill_tile);
        table[960..1024].fill(0);
    }

    /// Sets tile `(col, row)` (`0..32`, `0..30`) in nametable `nt` (`0` or `1`).
    pub fn set_tile(&mut self, nt: usize, col: usize, row: usize, tile: u8) {
        if col < 32 && row < 30 {
            self.nametables[nt & 1][row * 32 + col] = tile;
        }
    }

    /// Writes ASCII text starting at `(col, row)` in nametable `nt` using direct
    /// ASCII tile IDs (as mapped in retail CHR banks `24..25` / `32..33`).
    pub fn put_ascii(&mut self, nt: usize, col: usize, row: usize, text: &str) {
        for (i, b) in text.bytes().enumerate() {
            let c = col + i;
            if c >= 32 {
                break;
            }
            self.set_tile(nt, c, row, b);
        }
    }

    /// Writes ASCII text centered horizontally on `row` of nametable `nt`.
    pub fn put_ascii_centered(&mut self, nt: usize, row: usize, text: &str) {
        let len = text.len().min(32);
        let col = (32 - len) / 2;
        self.put_ascii(nt, col, row, text);
    }

    /// Sets the 2-bit BG palette index (`0..=3`) for the 2×2 tile attribute
    /// cell containing `(col, row)` in nametable `nt`.
    pub fn set_attr_cell(&mut self, nt: usize, col: usize, row: usize, pal: u8) {
        if col >= 32 || row >= 30 {
            return;
        }
        let attr_idx = 960 + (row / 4) * 8 + (col / 4);
        let shift = ((row & 2) * 2) + (col & 2);
        let mask = !(0x03u8 << shift);
        let table = &mut self.nametables[nt & 1];
        table[attr_idx] = (table[attr_idx] & mask) | ((pal & 0x03) << shift);
    }

    /// Fills a rectangular tile region's attribute quadrants with palette `pal`.
    pub fn fill_attr_rect(
        &mut self,
        nt: usize,
        col: usize,
        row: usize,
        w: usize,
        h: usize,
        pal: u8,
    ) {
        for r in row..(row + h).min(30) {
            for c in col..(col + w).min(32) {
                self.set_attr_cell(nt, c, r, pal);
            }
        }
    }

    /// Sets all 64 attribute bytes of nametable `nt` to uniform palette `pal`.
    pub fn fill_attr(&mut self, nt: usize, pal: u8) {
        let p = pal & 0x03;
        let packed = p | (p << 2) | (p << 4) | (p << 6);
        self.nametables[nt & 1][960..1024].fill(packed);
    }

    /// Places one hardware OAM sprite (`slot` in `0..64`). Note that `y` is the
    /// raw NES OAM Y byte (rendered starting at scanline `y + 1`).
    pub fn put_sprite(&mut self, slot: usize, x: u8, y: u8, tile: u8, attr: u8) {
        if slot < 64 {
            let off = slot * 4;
            self.oam[off] = y;
            self.oam[off + 1] = tile;
            self.oam[off + 2] = attr;
            self.oam[off + 3] = x;
        }
    }

    /// Hides all 64 OAM sprites.
    pub fn clear_sprites(&mut self) {
        for s in 0..64 {
            self.oam[s * 4] = 0xFF;
        }
    }

    /// Renders the complete `256 x 240` NES 2C02 frame into `fb` using
    /// `chr_banks` and Audible's default NTSC [`NES_PALETTE`].
    pub fn render(&self, fb: &mut FrameBuffer, chr_banks: &[u8]) {
        self.render_with_palette(fb, chr_banks, &NES_PALETTE);
    }

    /// Renders the complete `256 x 240` NES 2C02 frame into `fb` using
    /// `chr_banks` and a caller-supplied 64-entry 2C02 master RGB palette.
    pub fn render_with_palette(
        &self,
        fb: &mut FrameBuffer,
        chr_banks: &[u8],
        palette: &[[u8; 3]; 64],
    ) {
        let mut indices = [0u8; NES_PIXEL_COUNT];
        self.render_indexed(&mut indices, chr_banks);
        fb.fill_from_indexed(&indices, palette);
    }

    /// Renders the complete `256 x 240` NES 2C02 frame as raw 6-bit 2C02
    /// palette indices (`0x00..=0x3F`) prior to NTSC RGB lookup.
    pub fn render_indexed(&self, indices: &mut [u8; NES_PIXEL_COUNT], chr_banks: &[u8]) {
        let color_mask = if (self.ppu_mask & 0x01) != 0 {
            0x30
        } else {
            0x3F
        };
        let bg0 = self.palette_ram[0] & color_mask;
        indices.fill(bg0);

        if chr_banks.len() < CHR_1K_BYTES {
            return;
        }

        let show_bg_left = (self.ppu_mask & 0x02) != 0;
        let show_sp_left = (self.ppu_mask & 0x04) != 0;
        let show_bg = (self.ppu_mask & 0x08) != 0;
        let show_sp = (self.ppu_mask & 0x10) != 0;
        let mut bg_opaque = [false; NES_PIXEL_COUNT];

        // 1. Background scanlines (respecting left-8px clipping & MMC3 scanline split bands)
        if show_bg {
            let bg_x_start = if show_bg_left { 0usize } else { 8usize };
            for y in 0..NES_HEIGHT {
                let (slots, scroll_x, scroll_y, ctrl) = self.band_for_scanline(y as u8);
                let bg_pattern_slot_base = if (ctrl & 0x10) != 0 { 4usize } else { 0usize };
                let base_nt_x = usize::from(ctrl & 1);
                let (tile_row, fine_y) = step_2c02_vertical_scroll(scroll_y, y);
                let row_off = y * NES_WIDTH;

                for x in bg_x_start..NES_WIDTH {
                    let world_x = (x + usize::from(scroll_x) + base_nt_x * 256) & 511;
                    let nt = (world_x >> 8) & 1;
                    let nt_x = world_x & 255;
                    let tile_col = nt_x / 8;
                    let fine_x = nt_x & 7;

                    let table = &self.nametables[nt];
                    let tile_id = usize::from(table[tile_row * 32 + tile_col]);
                    let ci = sample_chr_pixel(
                        chr_banks,
                        &slots,
                        bg_pattern_slot_base + (tile_id >> 6),
                        tile_id & 0x3F,
                        fine_x,
                        fine_y,
                    );
                    if ci != 0 {
                        let attr_byte = table[960 + (tile_row / 4) * 8 + (tile_col / 4)];
                        let shift = ((tile_row & 2) * 2) + (tile_col & 2);
                        let pal = usize::from((attr_byte >> shift) & 0x03);
                        let nes_idx = self.palette_ram[pal * 4 + usize::from(ci)] & color_mask;
                        indices[row_off + x] = nes_idx;
                        bg_opaque[row_off + x] = true;
                    }
                }
            }
        }

        // 2. OAM sprites evaluated per scanline in OAM order (0..64):
        //    - Hardware 8-sprites-per-scanline limit.
        //    - Uses the active scanline's MMC3 band (`chr_slots` & `ppu_ctrl`).
        //    - First non-zero sprite pixel in OAM order wins sprite priority;
        //      then that winning sprite's `behind_bg` bit is resolved against
        //      `bg_opaque` (so a higher-priority behind-BG sprite masks a
        //      lower-priority front sprite over opaque BG, matching 2C02 hardware).
        if show_sp {
            for y in 0..NES_HEIGHT {
                let (slots, _, _, ctrl) = self.band_for_scanline(y as u8);
                let sprite_8x16 = (ctrl & 0x20) != 0;
                let sp_h = if sprite_8x16 { 16usize } else { 8usize };
                let sprite_table_8x8 = if (ctrl & 0x08) != 0 { 4usize } else { 0usize };

                // Collect up to 8 sprites covering scanline `y` in OAM order.
                let mut line_sprites = [0usize; 8];
                let mut line_count = 0usize;
                for s in 0..64 {
                    let oam_y = self.oam[s * 4];
                    if oam_y >= 0xEF {
                        continue;
                    }
                    let sy0 = usize::from(oam_y) + 1;
                    if y >= sy0 && y < sy0 + sp_h {
                        line_sprites[line_count] = s;
                        line_count += 1;
                        if line_count == 8 {
                            break;
                        }
                    }
                }
                if line_count == 0 {
                    continue;
                }

                let row_off = y * NES_WIDTH;
                let mut sp_claimed = [false; NES_WIDTH];
                for &s in &line_sprites[..line_count] {
                    let sy0 = usize::from(self.oam[s * 4]) + 1;
                    let tile_byte = self.oam[s * 4 + 1];
                    let attr = self.oam[s * 4 + 2];
                    let sx0 = usize::from(self.oam[s * 4 + 3]);

                    let flip_h = (attr & 0x40) != 0;
                    let flip_v = (attr & 0x80) != 0;
                    let behind_bg = (attr & 0x20) != 0;
                    let pal = usize::from(attr & 0x03);

                    let dy = y - sy0;
                    let src_y = if flip_v { sp_h - 1 - dy } else { dy };
                    let (slot_idx, tile_in_1k, fine_y) = if sprite_8x16 {
                        let table_base = if (tile_byte & 1) != 0 { 4usize } else { 0usize };
                        let tile_id = usize::from(tile_byte & 0xFE) + usize::from(src_y >= 8);
                        (table_base + (tile_id >> 6), tile_id & 0x3F, src_y & 7)
                    } else {
                        let tile_id = usize::from(tile_byte);
                        (sprite_table_8x8 + (tile_id >> 6), tile_id & 0x3F, src_y)
                    };

                    for dx in 0..8usize {
                        let x = sx0 + dx;
                        if x >= NES_WIDTH || (x < 8 && !show_sp_left) || sp_claimed[x] {
                            continue;
                        }
                        let src_x = if flip_h { 7 - dx } else { dx };
                        let ci = sample_chr_pixel(
                            chr_banks, &slots, slot_idx, tile_in_1k, src_x, fine_y,
                        );
                        if ci != 0 {
                            sp_claimed[x] = true;
                            if !(behind_bg && bg_opaque[row_off + x]) {
                                let nes_idx =
                                    self.palette_ram[16 + pal * 4 + usize::from(ci)] & color_mask;
                                indices[row_off + x] = nes_idx;
                            }
                        }
                    }
                }
            }
        }
    }

    fn band_for_scanline(&self, y: u8) -> ([u8; 8], u16, u8, u8) {
        let mut cur = (self.chr_slots, self.scroll_x, self.scroll_y, self.ppu_ctrl);
        for band in &self.bands {
            if y >= band.start_y {
                cur = (band.chr_slots, band.scroll_x, band.scroll_y, band.ppu_ctrl);
            }
        }
        cur
    }
}

#[inline]
fn step_2c02_vertical_scroll(scroll_y: u8, y: usize) -> (usize, usize) {
    let sy = usize::from(scroll_y);
    if sy < 240 {
        let world_y = (sy + y) % 240;
        (world_y / 8, world_y & 7)
    } else {
        // Real NES 2C02 hardware: `scroll_y` in `240..=255` starts in
        // `coarse_y` 30..=31 (attribute table bytes) and wraps 31 -> 0 without
        // flipping nametable, shifting row 0 down by `256 - scroll_y` scanlines.
        let neg_lines = 256 - sy;
        if y < neg_lines {
            let raw_y = sy + y;
            (raw_y / 8, raw_y & 7)
        } else {
            let world_y = (y - neg_lines) % 240;
            (world_y / 8, world_y & 7)
        }
    }
}

#[inline]
fn sample_chr_pixel(
    chr_banks: &[u8],
    slots: &[u8; 8],
    slot_idx: usize,
    tile_in_1k: usize,
    px: usize,
    py: usize,
) -> u8 {
    let bank_count = chr_banks.len() / CHR_1K_BYTES;
    if bank_count == 0 {
        return 0;
    }
    let bank = usize::from(slots[slot_idx & 7]) % bank_count;
    let base = bank * CHR_1K_BYTES + tile_in_1k * 16;
    let p0 = chr_banks[base + py];
    let p1 = chr_banks[base + py + 8];
    let bit = 7 - px;
    ((p0 >> bit) & 1) | (((p1 >> bit) & 1) << 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ppu::nes_color;

    #[test]
    fn ppu2c02_renders_nametable_attributes_8x16_sprites_and_scanline_splits() {
        let mut chr = vec![0u8; 10 * CHR_1K_BYTES];
        // Bank 0 tile 1: solid color index 1
        chr[16..24].fill(0xFF);
        // Bank 4 tile 2 (sprite bank top half): solid color index 2
        chr[4 * CHR_1K_BYTES + 32..4 * CHR_1K_BYTES + 40].fill(0x00);
        chr[4 * CHR_1K_BYTES + 40..4 * CHR_1K_BYTES + 48].fill(0xFF);
        // Bank 8 tile 3 (post-split sprite bank bottom half): solid color index 3
        chr[8 * CHR_1K_BYTES + 48..8 * CHR_1K_BYTES + 64].fill(0xFF);
        // Bank 9 tile 1 (post-split BG bank): solid color index 2
        chr[9 * CHR_1K_BYTES + 16..9 * CHR_1K_BYTES + 24].fill(0x00);
        chr[9 * CHR_1K_BYTES + 24..9 * CHR_1K_BYTES + 32].fill(0xFF);

        let mut ppu = Ppu2C02::new();
        ppu.palette_ram[0] = 0x0F; // black backdrop
        ppu.palette_ram[1] = 0x30; // BG pal 0 color 1 = white
        ppu.palette_ram[2] = 0x21; // BG pal 0 color 2 = cyan
        ppu.palette_ram[5] = 0x1A; // BG pal 1 color 1 = green
        ppu.palette_ram[18] = 0x25; // SP pal 0 color 2 = magenta
        ppu.palette_ram[19] = 0x28; // SP pal 0 color 3 = gold
        ppu.palette_ram[22] = 0x16; // SP pal 1 color 2 = red
        ppu.clear_nametable(0, 0);
        ppu.set_tile(0, 0, 0, 1);
        ppu.set_tile(0, 2, 0, 1);
        ppu.set_attr_cell(0, 2, 0, 1);
        // Tile at row 3 (y=24..32) to verify scanline band switch at y=24
        ppu.set_tile(0, 0, 3, 1);
        // Opaque BG tile at (8, 0) for behind-BG sprite masking check
        ppu.set_tile(0, 8, 0, 1);

        // 8x16 sprite crossing scanline split y=24: top rows (16..24) use bank 4 tile 2 (ci=2 -> $25),
        // bottom rows (24..32) use post-split bank 8 tile 3 (ci=3 -> $28).
        ppu.ppu_ctrl = 0xA8;
        ppu.bands.push(ScanlineBand {
            start_y: 24,
            chr_slots: [9, 1, 2, 3, 8, 5, 6, 7],
            scroll_x: 0,
            scroll_y: 0,
            ppu_ctrl: 0xA8,
        });
        ppu.put_sprite(0, 32, 15, 0x03, 0x00);

        // Priority mux test over opaque BG at x=64, y=1:
        // OAM slot 1 (higher priority) is behind-BG; OAM slot 2 (lower priority) is in-front (red $16).
        // Real 2C02 hardware lets slot 1 win sprite mux, then hides it behind BG -> pixel stays BG white ($30).
        ppu.put_sprite(1, 64, 0, 0x03, 0x20);
        ppu.put_sprite(2, 64, 0, 0x03, 0x01);

        // 8-sprites-per-scanline limit at y=41: place 9 sprites on y=40 (sy0=41); 9th must be dropped.
        for i in 0..9usize {
            ppu.put_sprite(10 + i, (i as u8) * 16, 40, 0x03, 0x00);
        }

        let mut fb = FrameBuffer::new();
        ppu.render(&mut fb, &chr);

        // Tile (0,0) -> BG pal 0 color 1 = white ($30)
        assert_eq!(&fb.as_rgb24()[0..3], &nes_color(0x30));
        // Tile (2,0) at x=16 -> BG pal 1 color 1 = green ($1A)
        assert_eq!(&fb.as_rgb24()[16 * 3..16 * 3 + 3], &nes_color(0x1A));
        // Post-split BG tile (0,3) at y=24 uses bank 9 (ci=2 -> cyan $21)
        let split_bg = (24 * NES_WIDTH) * 3;
        assert_eq!(&fb.as_rgb24()[split_bg..split_bg + 3], &nes_color(0x21));
        // Sprite 0 top half at (32, 16) -> bank 4 magenta ($25); bottom half at (32, 24) -> bank 8 gold ($28)
        let sp_top = (16 * NES_WIDTH + 32) * 3;
        let sp_bot = (24 * NES_WIDTH + 32) * 3;
        assert_eq!(&fb.as_rgb24()[sp_top..sp_top + 3], &nes_color(0x25));
        assert_eq!(&fb.as_rgb24()[sp_bot..sp_bot + 3], &nes_color(0x28));
        // Behind-BG higher-priority sprite masks lower-priority front sprite over opaque BG
        let masked = (NES_WIDTH + 64) * 3;
        assert_eq!(&fb.as_rgb24()[masked..masked + 3], &nes_color(0x30));
        // 8th sprite (x=7*16=112, y=49 = bottom half using post-split bank 8 tile 3 -> gold $28) draws;
        // 9th sprite (x=8*16=128, y=49) is dropped by the hardware 8-sprites-per-scanline limit.
        let sp8 = (49 * NES_WIDTH + 112) * 3;
        let sp9 = (49 * NES_WIDTH + 128) * 3;
        assert_eq!(&fb.as_rgb24()[sp8..sp8 + 3], &nes_color(0x28));
        assert_eq!(&fb.as_rgb24()[sp9..sp9 + 3], &nes_color(0x0F));
    }

    #[test]
    fn scroll_y_0xff_emulates_2c02_negative_one_scanline_shift_and_attr_fetch() {
        let mut chr = vec![0u8; 8 * CHR_1K_BYTES];
        // Tile 1: solid color index 1
        chr[16..24].fill(0xFF);
        // Tile 2: solid color index 2 (used when attribute byte 0x02 is fetched on row 31)
        chr[32 + 8..32 + 16].fill(0xFF);

        let mut ppu = Ppu2C02::new();
        ppu.ppu_ctrl = 0x80;
        ppu.scroll_y = 0xFF;
        ppu.palette_ram[0] = 0x11; // blue backdrop
        ppu.palette_ram[1] = 0x30; // white
        ppu.palette_ram[2] = 0x25; // magenta
        ppu.clear_nametable(0, 0);
        ppu.set_tile(0, 0, 0, 1);
        // Row 31 col 0 reads nametable byte 31*32 + 0 = 992 (attr[32]).
        ppu.nametables[0][31 * 32] = 2;

        let mut indices = [0u8; NES_PIXEL_COUNT];
        ppu.render_indexed(&mut indices, &chr);

        // Scanline 0 reads row 31 fine_y 7 -> tile_id = nametables[0][992] = 2 -> color 0x25.
        assert_eq!(indices[0], 0x25);
        // Scanline 1..=8 reads nametable row 0 (tile 1 -> color 0x30), shifted down 1 px!
        assert_eq!(indices[NES_WIDTH], 0x30);
        assert_eq!(indices[8 * NES_WIDTH], 0x30);
        // Scanline 9 reads nametable row 1 (blank tile 0 -> backdrop 0x11).
        assert_eq!(indices[9 * NES_WIDTH], 0x11);
    }

    #[test]
    fn ppu_mask_clips_left_eight_pixels_and_applies_grayscale_mask() {
        let mut chr = vec![0u8; 8 * CHR_1K_BYTES];
        // Tile 1: solid color index 1
        chr[16..24].fill(0xFF);

        let mut ppu = Ppu2C02::new();
        ppu.ppu_ctrl = 0x80;
        ppu.palette_ram[0] = 0x11; // backdrop (grayscale -> 0x10)
        ppu.palette_ram[1] = 0x25; // BG color 1 (grayscale -> 0x20)
        ppu.palette_ram[17] = 0x16; // SP pal 0 color 1 (grayscale -> 0x10)
        ppu.clear_nametable(0, 0);
        ppu.set_tile(0, 0, 0, 1); // x = 0..8
        ppu.set_tile(0, 1, 0, 1); // x = 8..16
        ppu.put_sprite(0, 4, 15, 1, 0x00); // y = 16..24, x = 4..12 (spans left-8px boundary)

        // 1. Clip BG left 8px (`ppu_mask` bit 1 = 0), keep sprites left 8px (`bit 2 = 1`).
        ppu.ppu_mask = 0x1C;
        let mut indices = [0u8; NES_PIXEL_COUNT];
        ppu.render_indexed(&mut indices, &chr);
        assert_eq!(indices[0], 0x11, "x=0 BG must be clipped to backdrop");
        assert_eq!(indices[7], 0x11, "x=7 BG must be clipped to backdrop");
        assert_eq!(indices[8], 0x25, "x=8 BG must render normally");
        assert_eq!(indices[16 * NES_WIDTH + 4], 0x16, "x=4 sprite unclipped");

        // 2. Clip sprites left 8px (`bit 2 = 0`), keep BG left 8px (`bit 1 = 1`).
        ppu.ppu_mask = 0x1A;
        ppu.render_indexed(&mut indices, &chr);
        assert_eq!(indices[0], 0x25, "x=0 BG unclipped");
        assert_eq!(
            indices[16 * NES_WIDTH + 4],
            0x11,
            "x=4 sprite must be clipped to backdrop"
        );
        assert_eq!(
            indices[16 * NES_WIDTH + 8],
            0x16,
            "x=8 sprite right half must render"
        );

        // 3. Grayscale (`bit 0 = 1`) masks every output palette index with 0x30.
        ppu.ppu_mask = 0x1F;
        ppu.render_indexed(&mut indices, &chr);
        assert_eq!(indices[0], 0x20, "BG 0x25 -> grayscale 0x20");
        assert_eq!(
            indices[16 * NES_WIDTH + 4],
            0x10,
            "SP 0x16 -> grayscale 0x10"
        );
        assert_eq!(indices[100], 0x10, "backdrop 0x11 -> grayscale 0x10");
    }
}
