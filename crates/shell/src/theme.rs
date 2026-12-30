//! Shared emerald palette for the browser, sidebar and built-in pages.
use gpui::{Background, Rgba, linear_color_stop, linear_gradient, rgba};

pub const BG: u32 = 0x121b1b;
pub const PANE: u32 = 0x1a2927;
pub const RAISED: u32 = 0x263a36;
pub const RULE: u32 = 0x3b524c;
pub const FG: u32 = 0xe9f5ef;
pub const MUTED: u32 = 0xadc4bb;
pub const ACCENT: u32 = 0x54dda4;
pub const OK: u32 = 0xa4db8a;
pub const WARN: u32 = 0xf2b866;
pub const ERROR: u32 = 0xff9189;
pub const JOINED: u32 = 0x164535;
pub const JOINED_ACTIVE: u32 = 0x17573e;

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
    let (top, bottom) = if overlay { (0xf0, 0xdc) } else { (0xff, 0xff) };
    gradient(160., tint(0x15392f, top), tint(0x162120, bottom))
}

pub fn toolbar() -> Background {
    gradient(100., tint(0x19362d, 0xff), tint(PANE, 0xff))
}

pub fn panel() -> Background {
    gradient(125., tint(0x25483c, 0xe8), tint(RAISED, 0xcd))
}

pub fn primary() -> Background {
    gradient(115., tint(0x78e7b4, 0xff), tint(0x38ce91, 0xff))
}
