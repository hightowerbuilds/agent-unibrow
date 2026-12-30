//! Shared emerald palette for the browser, sidebar and built-in pages.
use gpui::{Background, Rgba, linear_color_stop, linear_gradient, rgba};

pub const BG: u32 = 0x14201e;
pub const PANE: u32 = 0x1c302b;
pub const RAISED: u32 = 0x284039;
pub const RULE: u32 = 0x405950;
pub const FG: u32 = 0xe9f5ef;
pub const MUTED: u32 = 0xbbd1c6;
pub const ACCENT: u32 = 0x68e7ac;
pub const OK: u32 = 0xa4db8a;
pub const WARN: u32 = 0xf2b866;
pub const ERROR: u32 = 0xffaba3;
pub const JOINED: u32 = 0x194b39;
pub const JOINED_ACTIVE: u32 = 0x1b5c42;

pub fn tint(color: u32, alpha: u8) -> Rgba {
    rgba((color << 8) | u32::from(alpha))
}

fn gradient(angle: f32, from: Rgba, to: Rgba) -> Background {
    linear_gradient(
        angle,
        linear_color_stop(from, 0.),
        linear_color_stop(to, 1.),
    )
}

// The overlay sits above a blurred page, which can be pure white.
pub fn sidebar(overlay: bool) -> Background {
    let (top, bottom) = if overlay { (0xf4, 0xdc) } else { (0xff, 0xff) };
    gradient(160., tint(0x1a503d, top), tint(0x14211f, bottom))
}

pub fn toolbar() -> Background {
    gradient(100., tint(0x1c4939, 0xff), tint(PANE, 0xff))
}

pub fn panel() -> Background {
    gradient(125., tint(0x285644, 0xe8), tint(PANE, 0xcd))
}

pub fn primary() -> Background {
    gradient(115., tint(0x96f5c6, 0xff), tint(0x33cf8c, 0xff))
}
