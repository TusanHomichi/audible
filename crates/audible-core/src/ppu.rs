//! Authentic `256 x 240` NES 2C02 software PPU framebuffer, 64-color NTSC
//! master palette, 2bpp CHR tile blitter, and clean-room 8x8 bitmap font.

/// Native NES PPU horizontal resolution in pixels.
pub const NES_WIDTH: usize = 256;

/// Native NES PPU height in pixels.
pub const NES_HEIGHT: usize = 240;

/// Total pixel count of one native NES PPU frame (`256 * 240`).
pub const NES_PIXEL_COUNT: usize = NES_WIDTH * NES_HEIGHT;

/// Packed RGB24 byte length of one native NES PPU frame (`256 * 240 * 3`).
pub const NES_RGB_LEN: usize = NES_PIXEL_COUNT * 3;

/// Authentic 64-entry NTSC NES 2C02 master RGB palette (`0x00..=0x3F`).
pub const NES_PALETTE: [[u8; 3]; 64] = [
    [0x62, 0x62, 0x62],
    [0x00, 0x1F, 0xB2],
    [0x24, 0x04, 0xC8],
    [0x52, 0x00, 0xB2],
    [0x73, 0x00, 0x76],
    [0x80, 0x00, 0x24],
    [0x73, 0x0B, 0x00],
    [0x52, 0x28, 0x00],
    [0x24, 0x44, 0x00],
    [0x00, 0x57, 0x00],
    [0x00, 0x5C, 0x00],
    [0x00, 0x53, 0x24],
    [0x00, 0x3C, 0x76],
    [0x00, 0x00, 0x00],
    [0x00, 0x00, 0x00],
    [0x00, 0x00, 0x00],
    [0xAB, 0xAB, 0xAB],
    [0x0D, 0x57, 0xFF],
    [0x4B, 0x30, 0xFF],
    [0x8A, 0x13, 0xFF],
    [0xBC, 0x08, 0xD6],
    [0xD2, 0x12, 0x69],
    [0xC7, 0x2E, 0x00],
    [0x9D, 0x54, 0x00],
    [0x60, 0x7B, 0x00],
    [0x20, 0x98, 0x00],
    [0x00, 0xA3, 0x00],
    [0x00, 0x99, 0x42],
    [0x00, 0x7D, 0xB4],
    [0x00, 0x00, 0x00],
    [0x00, 0x00, 0x00],
    [0x00, 0x00, 0x00],
    [0xFF, 0xFF, 0xFF],
    [0x53, 0xAE, 0xFF],
    [0x90, 0x85, 0xFF],
    [0xD3, 0x65, 0xFF],
    [0xFF, 0x57, 0xFF],
    [0xFF, 0x5D, 0xCF],
    [0xFF, 0x77, 0x57],
    [0xFA, 0x9E, 0x00],
    [0xBD, 0xC7, 0x00],
    [0x7A, 0xE7, 0x00],
    [0x43, 0xF6, 0x11],
    [0x26, 0xEF, 0x7E],
    [0x2C, 0xD5, 0xF6],
    [0x4E, 0x4E, 0x4E],
    [0x00, 0x00, 0x00],
    [0x00, 0x00, 0x00],
    [0xFF, 0xFF, 0xFF],
    [0xB6, 0xE1, 0xFF],
    [0xCE, 0xD1, 0xFF],
    [0xE9, 0xC3, 0xFF],
    [0xFF, 0xBC, 0xFF],
    [0xFF, 0xBD, 0xF4],
    [0xFF, 0xC6, 0xC3],
    [0xFF, 0xD5, 0x9A],
    [0xE9, 0xE6, 0x81],
    [0xCE, 0xF4, 0x81],
    [0xB6, 0xFB, 0x9A],
    [0xA9, 0xFA, 0xC3],
    [0xA9, 0xF0, 0xF4],
    [0xB8, 0xB8, 0xB8],
    [0x00, 0x00, 0x00],
    [0x00, 0x00, 0x00],
];

/// Converts an NES 2C02 palette index (`0..=0x3F`) into RGB24.
#[must_use]
pub const fn nes_color(index: u8) -> [u8; 3] {
    NES_PALETTE[(index & 0x3F) as usize]
}

/// Packed `256 x 240` RGB24 software PPU framebuffer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameBuffer {
    rgb24: Vec<u8>,
}

impl Default for FrameBuffer {
    fn default() -> Self {
        Self::new()
    }
}

impl FrameBuffer {
    /// Allocates a black `256 x 240` RGB24 framebuffer.
    #[must_use]
    pub fn new() -> Self {
        Self {
            rgb24: vec![0u8; NES_RGB_LEN],
        }
    }

    /// Returns the packed RGB24 pixel slice (`256 * 240 * 3` bytes).
    #[must_use]
    pub fn as_rgb24(&self) -> &[u8] {
        &self.rgb24
    }

    /// Populates every pixel from 6-bit NES 2C02 palette indices (`0x00..=0x3F`)
    /// using `palette`.
    pub fn fill_from_indexed(&mut self, indices: &[u8; NES_PIXEL_COUNT], palette: &[[u8; 3]; 64]) {
        for (dst, &idx) in self.rgb24.as_chunks_mut::<3>().0.iter_mut().zip(indices) {
            *dst = palette[(idx & 0x3F) as usize];
        }
    }

    /// Fills the entire framebuffer with `color`.
    pub fn clear(&mut self, color: [u8; 3]) {
        for px in self.rgb24.as_chunks_mut::<3>().0 {
            *px = color;
        }
    }

    /// Sets pixel `(x, y)` if inside `0..NES_WIDTH` × `0..NES_HEIGHT`.
    #[inline]
    pub fn set_pixel(&mut self, x: i32, y: i32, color: [u8; 3]) {
        if x < 0 || y < 0 || x >= NES_WIDTH as i32 || y >= NES_HEIGHT as i32 {
            return;
        }
        let off = (y as usize * NES_WIDTH + x as usize) * 3;
        self.rgb24[off..off + 3].copy_from_slice(&color);
    }

    /// Fills a clipped solid rectangle.
    pub fn fill_rect(&mut self, x: i32, y: i32, w: i32, h: i32, color: [u8; 3]) {
        if w <= 0 || h <= 0 {
            return;
        }
        let x0 = x.max(0).min(NES_WIDTH as i32) as usize;
        let y0 = y.max(0).min(NES_HEIGHT as i32) as usize;
        let x1 = (x + w).max(0).min(NES_WIDTH as i32) as usize;
        let y1 = (y + h).max(0).min(NES_HEIGHT as i32) as usize;
        for py in y0..y1 {
            let row = py * NES_WIDTH;
            for px in x0..x1 {
                let off = (row + px) * 3;
                self.rgb24[off..off + 3].copy_from_slice(&color);
            }
        }
    }

    /// Draws a 1-pixel clipped rectangle outline.
    pub fn stroke_rect(&mut self, x: i32, y: i32, w: i32, h: i32, color: [u8; 3]) {
        if w <= 0 || h <= 0 {
            return;
        }
        self.fill_rect(x, y, w, 1, color);
        self.fill_rect(x, y + h - 1, w, 1, color);
        self.fill_rect(x, y, 1, h, color);
        self.fill_rect(x + w - 1, y, 1, h, color);
    }

    /// Draws a classic NES double-bordered UI window panel.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_panel(
        &mut self,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        fill: [u8; 3],
        outer: [u8; 3],
        inner: [u8; 3],
    ) {
        self.fill_rect(x, y, w, h, fill);
        self.stroke_rect(x, y, w, h, outer);
        if w > 4 && h > 4 {
            self.stroke_rect(x + 2, y + 2, w - 4, h - 4, inner);
        }
    }

    /// Draws an authentic NES single-line rounded menu box (`03_main_menu` style).
    pub fn draw_rounded_box(
        &mut self,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        fill: [u8; 3],
        border: [u8; 3],
    ) {
        if w < 6 || h < 6 {
            return;
        }
        self.fill_rect(x + 1, y + 1, w - 2, h - 2, fill);
        self.fill_rect(x + 2, y, w - 4, 1, border);
        self.fill_rect(x + 2, y + h - 1, w - 4, 1, border);
        self.fill_rect(x, y + 2, 1, h - 4, border);
        self.fill_rect(x + w - 1, y + 2, 1, h - 4, border);
        self.set_pixel(x + 1, y + 1, border);
        self.set_pixel(x + w - 2, y + 1, border);
        self.set_pixel(x + 1, y + h - 2, border);
        self.set_pixel(x + w - 2, y + h - 2, border);
    }

    /// Draws a crisp right-pointing NES menu cursor triangle at `(x, y)` (matches OAM tile 0).
    pub fn draw_right_triangle(&mut self, x: i32, y: i32, color: [u8; 3]) {
        for row in 0..7 {
            let span = if row <= 3 { row + 1 } else { 7 - row };
            self.fill_rect(x, y + row, span * 2 - 1, 1, color);
        }
    }

    /// Draws a 12×11 pixel-art mini team helmet in the team's NES jersey/pants palette.
    pub fn draw_mini_helmet(&mut self, x: i32, y: i32, shell: [u8; 3], trim: [u8; 3]) {
        let outline = [0, 0, 0];
        let white = [255, 255, 255];
        // Shell silhouette
        self.fill_rect(x + 2, y, 6, 1, white);
        self.fill_rect(x + 1, y + 1, 8, 2, shell);
        self.fill_rect(x, y + 3, 10, 4, shell);
        self.fill_rect(x + 1, y + 7, 7, 2, shell);
        // Stripe / emblem accent
        self.fill_rect(x + 3, y + 2, 4, 2, trim);
        self.set_pixel(x + 4, y + 5, outline); // earhole
        // Facemask
        self.fill_rect(x + 8, y + 5, 3, 1, white);
        self.fill_rect(x + 8, y + 7, 3, 1, white);
        self.fill_rect(x + 10, y + 5, 1, 4, white);
        self.fill_rect(x + 7, y + 8, 4, 1, white);
    }

    /// Draws a small numeric player overhead marker (`1` or `2`) matching the NES field HUD.
    pub fn draw_player_badge(&mut self, cx: i32, top_y: i32, num: char, color: [u8; 3]) {
        self.draw_text(cx - 2, top_y + 1, &num.to_string(), [0, 0, 0]);
        self.draw_text(cx - 3, top_y, &num.to_string(), color);
    }

    /// Draws a mini NES controller diagram badge (`D-pad + B/A`) for the 2×4 playbook screen.
    pub fn draw_mini_pad_badge(
        &mut self,
        x: i32,
        y: i32,
        dir_col: u8,
        is_pass: bool,
        accent: [u8; 3],
    ) {
        let white = [255, 255, 255];
        let black = [0, 0, 0];
        self.fill_rect(x, y, 32, 12, black);
        self.stroke_rect(x, y, 32, 12, white);
        // Cross D-pad
        self.fill_rect(x + 6, y + 2, 3, 8, white);
        self.fill_rect(x + 3, y + 5, 9, 2, white);
        // Highlight directional arm (`0=Left, 1=Up, 2=Right, 3=Down`)
        match dir_col % 4 {
            0 => self.fill_rect(x + 3, y + 5, 3, 2, accent),
            1 => self.fill_rect(x + 6, y + 2, 3, 3, accent),
            2 => self.fill_rect(x + 9, y + 5, 3, 2, accent),
            _ => self.fill_rect(x + 6, y + 7, 3, 3, accent),
        }
        // B (left) and A (right) buttons
        self.stroke_rect(x + 17, y + 4, 5, 5, white);
        self.stroke_rect(x + 24, y + 4, 5, 5, white);
        if is_pass {
            self.fill_rect(x + 18, y + 5, 3, 3, accent);
        } else {
            self.fill_rect(x + 25, y + 5, 3, 3, accent);
        }
    }

    /// Blits one 8×8 2bpp NES CHR tile from `chr_banks` (`16 * 8 KiB`) with
    /// transparent index `0` and 3 visible colors `palette[1..=3]`.
    #[allow(clippy::too_many_arguments)]
    pub fn blit_chr_tile(
        &mut self,
        chr_banks: &[u8],
        bank: usize,
        tile_idx: usize,
        x: i32,
        y: i32,
        palette: [[u8; 3]; 4],
        flip_x: bool,
        flip_y: bool,
    ) {
        let base = bank * 8192 + tile_idx * 16;
        if base + 16 > chr_banks.len() {
            return;
        }
        let tile = &chr_banks[base..base + 16];
        for row in 0..8usize {
            let src_y = if flip_y { 7 - row } else { row };
            let p0 = tile[src_y];
            let p1 = tile[src_y + 8];
            for col in 0..8usize {
                let src_x = if flip_x { 7 - col } else { col };
                let bit = 7 - src_x;
                let color_idx = ((p0 >> bit) & 1) | (((p1 >> bit) & 1) << 1);
                if color_idx != 0 {
                    self.set_pixel(x + col as i32, y + row as i32, palette[color_idx as usize]);
                }
            }
        }
    }

    /// Draws uppercase/ASCII text at `(x, y)` with 6px horizontal advance (5×7 glyphs).
    pub fn draw_text(&mut self, x: i32, y: i32, text: &str, color: [u8; 3]) {
        let mut cx = x;
        for ch in text.chars() {
            let glyph = glyph_5x7(ch);
            for (row, &bits) in glyph.iter().enumerate() {
                for col in 0..5 {
                    if (bits >> (4 - col)) & 1 != 0 {
                        self.set_pixel(cx + col, y + row as i32, color);
                    }
                }
            }
            cx += 6;
        }
    }

    /// Draws text centered horizontally at vertical coordinate `y`.
    pub fn draw_text_centered(&mut self, y: i32, text: &str, color: [u8; 3]) {
        let width = (text.chars().count() as i32) * 6;
        let x = ((NES_WIDTH as i32) - width) / 2;
        self.draw_text(x, y, text, color);
    }

    /// Draws text with a 1-pixel black drop shadow for high legibility on turf.
    pub fn draw_text_shadow(&mut self, x: i32, y: i32, text: &str, color: [u8; 3]) {
        self.draw_text(x + 1, y + 1, text, [0, 0, 0]);
        self.draw_text(x, y, text, color);
    }

    /// Draws a classic NES football player sprite centered horizontally at `(cx, cy)`.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_player_sprite(
        &mut self,
        cx: i32,
        cy: i32,
        jersey: [u8; 3],
        pants: [u8; 3],
        skin: [u8; 3],
        has_ball: bool,
        is_controlled: bool,
        is_target: bool,
        facing_right: bool,
        anim_frame: u8,
        diving: bool,
    ) {
        let x = cx - 5;
        let y = cy - 7;
        // Ground shadow
        self.fill_rect(x + 1, y + 12, 8, 2, [0, 56, 0]);

        if diving {
            // Horizontal diving pose
            self.fill_rect(x - 2, y + 5, 14, 5, jersey);
            self.fill_rect(x - 1, y + 6, 4, 3, pants);
            let head_x = if facing_right { x + 10 } else { x - 4 };
            self.fill_rect(head_x, y + 5, 4, 4, jersey);
            self.fill_rect(head_x + 1, y + 6, 2, 2, skin);
        } else {
            // Helmet
            self.fill_rect(x + 2, y, 6, 4, jersey);
            self.fill_rect(x + 3, y, 4, 1, [255, 255, 255]);
            let face_x = if facing_right { x + 6 } else { x + 2 };
            self.fill_rect(face_x, y + 2, 2, 2, skin);

            // Shoulders & Jersey
            self.fill_rect(x + 1, y + 4, 8, 5, jersey);
            self.fill_rect(x + 3, y + 5, 4, 2, [255, 255, 255]); // jersey number highlight

            // Arms
            let arm_y = if (anim_frame & 1) == 0 { y + 5 } else { y + 4 };
            self.fill_rect(x, arm_y, 1, 3, skin);
            self.fill_rect(x + 9, y + 5, 1, 3, skin);

            // Pants & animated legs
            self.fill_rect(x + 2, y + 9, 6, 2, pants);
            let step = (anim_frame % 4) as i32;
            let (l_off, r_off) = match step {
                1 => (0, 2),
                3 => (2, 0),
                _ => (1, 1),
            };
            self.fill_rect(x + 2, y + 11, 2, 2 + l_off / 2, [255, 255, 255]);
            self.fill_rect(x + 6, y + 11, 2, 2 + r_off / 2, [255, 255, 255]);
        }

        // Pigskin tucked in arm when carrying
        if has_ball {
            let bx = if facing_right { x + 8 } else { x - 1 };
            self.fill_rect(bx, y + 5, 3, 2, [160, 74, 16]);
            self.set_pixel(bx + 1, y + 5, [255, 255, 255]);
        }

        // Classic overhead marker arrow for user-controlled player or pass target
        if is_controlled {
            self.draw_down_arrow(cx, y - 5, nes_color(0x28));
        } else if is_target {
            self.draw_down_arrow(cx, y - 5, nes_color(0x2A));
        }
    }

    /// Draws a small downward pointer triangle above `(cx, top_y)`.
    pub fn draw_down_arrow(&mut self, cx: i32, top_y: i32, color: [u8; 3]) {
        self.fill_rect(cx - 2, top_y, 5, 1, color);
        self.fill_rect(cx - 1, top_y + 1, 3, 1, color);
        self.set_pixel(cx, top_y + 2, color);
    }

    /// Draws a small right-pointing menu cursor (football icon) at `(x, y)`.
    pub fn draw_football_cursor(&mut self, x: i32, y: i32) {
        let brown = [176, 84, 24];
        let lace = [255, 255, 255];
        self.fill_rect(x + 1, y + 1, 6, 5, brown);
        self.fill_rect(x, y + 2, 8, 3, brown);
        self.fill_rect(x + 2, y + 3, 4, 1, lace);
        self.set_pixel(x + 3, y + 2, lace);
        self.set_pixel(x + 4, y + 2, lace);
    }

    /// Draws the airborne football at `(cx, cy)` with altitude `height_px` and ground shadow.
    pub fn draw_football(&mut self, cx: i32, cy: i32, height_px: i32) {
        self.fill_rect(cx - 2, cy, 4, 2, [0, 48, 0]);
        let fy = cy - height_px.max(0);
        self.fill_rect(cx - 2, fy - 1, 5, 3, [176, 84, 24]);
        self.fill_rect(cx - 1, fy - 2, 3, 5, [176, 84, 24]);
        self.fill_rect(cx - 1, fy, 3, 1, [255, 255, 255]);
    }
}

/// Clean-room 5×7 pixel bitmap font for crisp 256×240 NES readability.
const fn glyph_5x7(ch: char) -> [u8; 7] {
    match ch.to_ascii_uppercase() {
        'A' => [0x0E, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'B' => [0x1E, 0x11, 0x11, 0x1E, 0x11, 0x11, 0x1E],
        'C' => [0x0E, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0E],
        'D' => [0x1C, 0x12, 0x11, 0x11, 0x11, 0x12, 0x1C],
        'E' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x1F],
        'F' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x10],
        'G' => [0x0E, 0x11, 0x10, 0x17, 0x11, 0x11, 0x0F],
        'H' => [0x11, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'I' => [0x0E, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E],
        'J' => [0x07, 0x02, 0x02, 0x02, 0x12, 0x12, 0x0C],
        'K' => [0x11, 0x12, 0x14, 0x18, 0x14, 0x12, 0x11],
        'L' => [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1F],
        'M' => [0x11, 0x1B, 0x15, 0x15, 0x11, 0x11, 0x11],
        'N' => [0x11, 0x19, 0x15, 0x13, 0x11, 0x11, 0x11],
        'O' => [0x0E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'P' => [0x1E, 0x11, 0x11, 0x1E, 0x10, 0x10, 0x10],
        'Q' => [0x0E, 0x11, 0x11, 0x11, 0x15, 0x12, 0x0D],
        'R' => [0x1E, 0x11, 0x11, 0x1E, 0x14, 0x12, 0x11],
        'S' => [0x0F, 0x10, 0x10, 0x0E, 0x01, 0x01, 0x1E],
        'T' => [0x1F, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        'U' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'V' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x0A, 0x04],
        'W' => [0x11, 0x11, 0x11, 0x15, 0x15, 0x1B, 0x11],
        'X' => [0x11, 0x11, 0x0A, 0x04, 0x0A, 0x11, 0x11],
        'Y' => [0x11, 0x11, 0x0A, 0x04, 0x04, 0x04, 0x04],
        'Z' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x10, 0x1F],
        '0' => [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E],
        '1' => [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E],
        '2' => [0x0E, 0x11, 0x01, 0x02, 0x04, 0x08, 0x1F],
        '3' => [0x1E, 0x01, 0x01, 0x0E, 0x01, 0x01, 0x1E],
        '4' => [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02],
        '5' => [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E],
        '6' => [0x06, 0x08, 0x10, 0x1E, 0x11, 0x11, 0x0E],
        '7' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
        '8' => [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E],
        '9' => [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x0C],
        ':' => [0x00, 0x04, 0x04, 0x00, 0x04, 0x04, 0x00],
        ';' => [0x00, 0x04, 0x04, 0x00, 0x04, 0x04, 0x08],
        '.' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x0C, 0x0C],
        ',' => [0x00, 0x00, 0x00, 0x00, 0x04, 0x04, 0x08],
        '-' => [0x00, 0x00, 0x00, 0x1F, 0x00, 0x00, 0x00],
        '+' => [0x00, 0x04, 0x04, 0x1F, 0x04, 0x04, 0x00],
        '/' => [0x01, 0x02, 0x02, 0x04, 0x08, 0x08, 0x10],
        '!' => [0x04, 0x04, 0x04, 0x04, 0x04, 0x00, 0x04],
        '?' => [0x0E, 0x11, 0x01, 0x02, 0x04, 0x00, 0x04],
        '#' => [0x0A, 0x1F, 0x0A, 0x0A, 0x1F, 0x0A, 0x00],
        '&' => [0x0C, 0x12, 0x14, 0x08, 0x15, 0x12, 0x0D],
        '(' => [0x02, 0x04, 0x08, 0x08, 0x08, 0x04, 0x02],
        ')' => [0x08, 0x04, 0x02, 0x02, 0x02, 0x04, 0x08],
        '>' => [0x10, 0x08, 0x04, 0x02, 0x04, 0x08, 0x10],
        '<' => [0x02, 0x04, 0x08, 0x10, 0x08, 0x04, 0x02],
        '=' => [0x00, 0x00, 0x1F, 0x00, 0x1F, 0x00, 0x00],
        '*' => [0x04, 0x15, 0x0E, 0x1F, 0x0E, 0x15, 0x04],
        '\'' => [0x04, 0x04, 0x08, 0x00, 0x00, 0x00, 0x00],
        _ => [0x00; 7],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn framebuffer_draws_text_panels_and_chr_tiles_in_bounds() {
        let mut fb = FrameBuffer::new();
        assert_eq!(fb.as_rgb24().len(), NES_RGB_LEN);
        fb.clear(nes_color(0x0F));
        fb.draw_panel(
            8,
            8,
            64,
            32,
            nes_color(0x01),
            nes_color(0x30),
            nes_color(0x28),
        );
        fb.draw_text(14, 16, "AUDIBLE", nes_color(0x30));
        assert!(fb.as_rgb24().contains(&0xFF));

        let mut chr = vec![0u8; 8192];
        chr[0] = 0xFF;
        chr[8] = 0x00;
        let pal = [[0, 0, 0], [10, 20, 30], [40, 50, 60], [70, 80, 90]];
        fb.blit_chr_tile(&chr, 0, 0, 0, 0, pal, false, false);
        assert_eq!(&fb.as_rgb24()[0..3], &[10, 20, 30]);
    }
}
