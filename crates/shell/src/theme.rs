//! Shared black and emerald palette for the browser, sidebar and built-in pages.
use gpui::{Rgba, rgba};

pub const BG: u32 = 0x101010;
pub const PANE: u32 = 0x191919;
pub const RAISED: u32 = 0x242424;
pub const RULE: u32 = 0x3b5d4e;
pub const FG: u32 = 0xf2f2f2;
pub const MUTED: u32 = 0xc2c2c2;
pub const ACCENT: u32 = 0x68e7ac;
pub const OK: u32 = 0xa4db8a;
pub const WARN: u32 = 0xf2b866;
pub const ERROR: u32 = 0xffaba3;
pub const JOINED: u32 = 0x141a17;
pub const JOINED_ACTIVE: u32 = 0x12241b;

pub fn tint(color: u32, alpha: u8) -> Rgba {
    rgba((color << 8) | u32::from(alpha))
}

pub fn surface() -> Rgba {
    tint(PANE, 0xcc)
}

pub fn sidebar(overlay: bool) -> Rgba {
    // Even over a white page, the translucent black overlay tops out at #242424.
    if overlay { tint(0, 0xdb) } else { surface() }
}

pub fn panel() -> Rgba {
    tint(RAISED, 0x99)
}
