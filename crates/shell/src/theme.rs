//! Shared black and emerald palette for the browser, sidebar and built-in pages.
use gpui::{Div, ElementId, Rgba, Stateful, div, prelude::*, rgb, rgba};

pub const BG: u32 = 0x101010;
pub const PANE: u32 = 0x191919;
pub const RAISED: u32 = 0x242424;
pub const HOVER: u32 = 0x323232;
pub const DISABLED: u32 = 0x838383;
pub const RULE: u32 = 0x3b5d4e;
pub const FG: u32 = 0xf2f2f2;
pub const MUTED: u32 = 0xc2c2c2;
pub const ACCENT: u32 = 0x68e7ac;
pub const OK: u32 = 0xa4db8a;
pub const WARN: u32 = 0xf2b866;
pub const ERROR: u32 = 0xffaba3;
pub const JOINED: u32 = 0x141a17;
pub const JOINED_ACTIVE: u32 = 0x12241b;

// Keep long-form chat text separate from the brighter controls.
pub mod chat {
    pub const BODY: u32 = 0xd9dbde;
    pub const USER: u32 = 0xe4e9ee;
    pub const SECONDARY: u32 = 0xa9b1bc;
    pub const LINK: u32 = 0x93c5fd;
    pub const SELECTION: u32 = 0x234338;
}

/// Shared treatment for primary and secondary actions, including permission prompts.
pub fn action(id: impl Into<ElementId>, primary: bool) -> Stateful<Div> {
    div()
        .id(id)
        .rounded_md()
        .bg(rgb(RAISED))
        .text_color(rgb(if primary { FG } else { MUTED }))
        .when(primary, |d| d.font_weight(gpui::FontWeight::SEMIBOLD))
        .cursor_pointer()
        .hover(|s| s.bg(rgb(HOVER)).text_color(rgb(FG)))
}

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
