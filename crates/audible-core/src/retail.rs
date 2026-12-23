//! Data model for optional retail presentation assets extracted locally from a
//! user's cartridge into `packs/base/retail/presentation.json`.
//!
//! Remains 100% clean-room and dependency-free inside `audible-core`: no ROM
//! bytes, graphics, or third-party trademarks live in this crate. When
//! `LeagueData::retail` is `None` (e.g. `packs/sandbox/`), Audible renders
//! through its clean-room placeholder renderer. When `Some`, Audible renders
//! 1:1 through [`crate::Ppu2C02`] using the user's extracted CHR banks,
//! palettes, nametable strings, helmets, shield OAM, and field metatiles.

/// Extracted retail 2C02 palettes (16-byte BG or Sprite palette blocks).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetailPalettes {
    /// Title screen BG palette (`0x1A200`).
    pub title_bg: [u8; 16],
    /// Main Menu / Preseason BG palette (`0x1A130`).
    pub menu_bg: [u8; 16],
    /// Main Menu / Preseason Sprite palette (`0x1A840`).
    pub menu_sp: [u8; 16],
    /// 28-Team Select BG palette (`0x1A140`).
    pub team_select_bg: [u8; 16],
    /// 28-Team Select Sprite palette (`0x1A830`).
    pub team_select_sp: [u8; 16],
    /// Coin Toss Stadium BG palette (`0x1A000`).
    pub coin_toss_bg: [u8; 16],
    /// On-Field BG palette (`0x2C409`).
    pub field_bg: [u8; 16],
    /// 2×4 Playbook BG palette (`0x1A0F0`).
    pub playbook_bg: [u8; 16],
    /// 2×4 Playbook Sprite palette (`0x1A610`).
    pub playbook_sp: [u8; 16],
}

/// Extracted 2×2 BG tile descriptor and optional OAM overlay sprites for one
/// team's helmet on the 28-Team Select grid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetailHelmet {
    /// Four 8×8 CHR tile IDs `[tl, tr, bl, br]` in `kb 122..123`.
    pub tiles: [u8; 4],
    /// 2-bit BG attribute palette index (`0..=3`).
    pub bg_pal: u8,
    /// Optional OAM overlay sprites `(dy, tile, attr, dx)` rendered over the helmet.
    pub overlays: Vec<[u8; 4]>,
}

/// One 4×4 tile metatile block plus its packed attribute byte.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetailBlock4x4 {
    /// 16 row-major CHR tile IDs (`4 × 4`).
    pub tiles: [u8; 16],
    /// Packed 2C02 attribute byte for this 4×4 block.
    pub attr: u8,
}

/// Exact 1-based song numbers (`1..=69`) in `audio/soundtrack.nsf` for each
/// [`crate::MusicTrack`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetailNsfTracks {
    /// Title screen theme.
    pub title: u8,
    /// Main menu / team select theme.
    pub menu: u8,
    /// Play-call huddle theme.
    pub play_call: u8,
    /// On-field live gameplay theme.
    pub on_field: u8,
    /// Touchdown fanfare.
    pub touchdown: u8,
    /// Turnover sting.
    pub turnover: u8,
    /// Halftime theme.
    pub halftime: u8,
    /// Post-game highlights theme.
    pub post_game: u8,
}

/// Complete retail presentation metadata loaded from `packs/base/retail/presentation.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetailPresentation {
    /// 30 abbreviations (28 teams + 2 conference all-stars).
    pub team_abbrs: Vec<String>,
    /// 28 team city names.
    pub team_cities: Vec<String>,
    /// 30 team mascots (28 teams + 2 conference all-stars).
    pub team_mascots: Vec<String>,
    /// 2×2 big-letter font top-row tile pairs (`64` ASCII chars `0x20..0x5F` × 2).
    pub big_font_top: [u8; 128],
    /// 2×2 big-letter font bottom-row tile pairs (`64` ASCII chars `0x20..0x5F` × 2).
    pub big_font_bot: [u8; 128],
    /// Exact retail 2C02 palettes.
    pub palettes: RetailPalettes,
    /// 10×7 Main Menu right-side shield OAM `(attr, tile)` grid (`0x80` = empty).
    pub menu_shield_oam: Vec<[u8; 2]>,
    /// 28 team helmets for the Team Select grid.
    pub team_helmets: Vec<RetailHelmet>,
    /// Raw tile bytes for the blinking Title start prompt.
    pub title_start_bytes: Vec<u8>,
    /// Title copyright line.
    pub title_copyright: String,
    /// Title licensee line.
    pub title_licensee: String,
    /// Title "LICENSED BY" line.
    pub title_licensed_by: String,
    /// 15 × 4×4 metatile blocks for the Title screen emblem (Bank 11 `0x16462`).
    pub title_logo_blocks: Vec<RetailBlock4x4>,
    /// Main Menu top big-font brand line.
    pub menu_brand: String,
    /// Main Menu second big-font title line.
    pub menu_subtitle: String,
    /// Main Menu header attribute bytes (`$27C2..$27C4`, extracted from Bank 15).
    pub menu_header_attrs: [u8; 3],
    /// Main Menu rounded box header (`YEAR LEAGUE`).
    pub menu_box_header: String,
    /// Main Menu 4 choice labels.
    pub main_menu_rows: Vec<String>,
    /// Preseason Mode 6 choice labels.
    pub preseason_modes: Vec<String>,
    /// Team Select top-left heading.
    pub team_select_left: String,
    /// Team Select top-right heading.
    pub team_select_right: String,
    /// Conference 1 banner raw tile bytes (including flanking stars).
    pub conf1_banner: Vec<u8>,
    /// Conference 2 banner raw tile bytes (including flanking stars).
    pub conf2_banner: Vec<u8>,
    /// 10 × 4×4 Coin Toss stadium metatile blocks (Bank 10 `0x14000`).
    pub stadium_blocks: Vec<RetailBlock4x4>,
    /// 6 × 4×4 blocks for the 50-yard midfield strip (crowd, `50`, shield, bottom `50`).
    pub midfield_50_blocks: Vec<RetailBlock4x4>,
    /// Retail `.nsf` track mapping.
    pub nsf_tracks: RetailNsfTracks,
}

impl RetailPresentation {
    /// Writes `text` in 2×2 big-letter CHR tiles into nametable `nt` at `(col, row)`.
    pub fn put_big_text(
        &self,
        ppu: &mut crate::Ppu2C02,
        nt: usize,
        col: usize,
        row: usize,
        text: &str,
    ) {
        for (i, b) in text.bytes().enumerate() {
            let c = col + i * 2;
            if c + 1 >= 32 || row + 1 >= 30 {
                break;
            }
            if b == b' ' {
                ppu.set_tile(nt, c, row, 0x00);
                ppu.set_tile(nt, c + 1, row, 0x00);
                ppu.set_tile(nt, c, row + 1, 0x00);
                ppu.set_tile(nt, c + 1, row + 1, 0x00);
                continue;
            }
            if (0x20..0x60).contains(&b) {
                let idx = usize::from(b - 0x20) * 2;
                ppu.set_tile(nt, c, row, self.big_font_top[idx]);
                ppu.set_tile(nt, c + 1, row, self.big_font_top[idx + 1]);
                ppu.set_tile(nt, c, row + 1, self.big_font_bot[idx]);
                ppu.set_tile(nt, c + 1, row + 1, self.big_font_bot[idx + 1]);
            }
        }
    }

    /// Returns the track index in `audio/soundtrack.nsf` for `track`.
    #[must_use]
    pub const fn nsf_track_for(&self, track: crate::MusicTrack) -> u8 {
        match track {
            crate::MusicTrack::Title => self.nsf_tracks.title,
            crate::MusicTrack::Menu => self.nsf_tracks.menu,
            crate::MusicTrack::PlayCall => self.nsf_tracks.play_call,
            crate::MusicTrack::OnField => self.nsf_tracks.on_field,
            crate::MusicTrack::Touchdown => self.nsf_tracks.touchdown,
            crate::MusicTrack::Turnover => self.nsf_tracks.turnover,
            crate::MusicTrack::Halftime => self.nsf_tracks.halftime,
            crate::MusicTrack::PostGame => self.nsf_tracks.post_game,
        }
    }
}
