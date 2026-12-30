//! Shared emerald palette for the browser, sidebar and built-in pages.
use gpui::{Rgba, rgba};

pub const BG: u32 = 0x15191a;
pub const PANE: u32 = 0x202927;
pub const RAISED: u32 = 0x303e3b;
pub const RULE: u32 = 0x426256;
pub const FG: u32 = 0xe9f5ef;
pub const MUTED: u32 = 0xbbd1c6;
pub const ACCENT: u32 = 0x68e7ac;
pub const OK: u32 = 0xa4db8a;
pub const WARN: u32 = 0xf2b866;
pub const ERROR: u32 = 0xffaba3;
pub const JOINED: u32 = 0x203d34;
pub const JOINED_ACTIVE: u32 = 0x24533f;

pub fn tint(color: u32, alpha: u8) -> Rgba {
    rgba((color << 8) | u32::from(alpha))
}

pub fn surface() -> Rgba {
    tint(PANE, 0xcc)
}

pub fn sidebar(overlay: bool) -> Rgba {
    // Keep labels legible even when the blurred page underneath is white.
    if overlay { tint(BG, 0xcf) } else { surface() }
}

pub fn panel() -> Rgba {
    tint(RAISED, 0x99)
}
