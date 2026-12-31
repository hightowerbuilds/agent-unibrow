//! The app's look: black, grays and white, with four colors and two fonts.
//!
//! The colors are for meaning (green on, orange attention, red stop, blue
//! links) and for telling chats and frames apart. Nothing else is colored.
use gpui::{App, Div, ElementId, Rgba, SharedString, Stateful, div, prelude::*, rgb, rgba};

pub const BG: u32 = 0x101010;
pub const PANE: u32 = 0x191919;
pub const RAISED: u32 = 0x242424;
pub const HOVER: u32 = 0x323232;
pub const DISABLED: u32 = 0x838383;
pub const RULE: u32 = 0x343434;
pub const FG: u32 = 0xf2f2f2;
pub const MUTED: u32 = 0xc2c2c2;

pub const GREEN: u32 = 0x68e7ac;
pub const BLUE: u32 = 0x1e90ff;
pub const ORANGE: u32 = 0xff9f43;
pub const RED: u32 = 0xfa7a6c;
/// What chats and frames are marked with, in the order they're handed out:
/// with one open there is only the app's green.
pub const MARKS: [u32; 4] = [GREEN, BLUE, ORANGE, RED];

pub const ACCENT: u32 = GREEN;
pub const OK: u32 = GREEN;
pub const WARN: u32 = ORANGE;
pub const ERROR: u32 = RED;
pub const JOINED: u32 = 0x1a1a1a;
pub const JOINED_ACTIVE: u32 = 0x2a2a2a;

/// Reading and controls.
pub const SANS: &str = "Lato";
/// What should stand out from the prose: headings, code, names of models,
/// and the small facts around a message.
pub const MONO: &str = "JetBrains Mono";

/// The fonts travel with the app (`fonts/`, both under the OFL).
pub fn load_fonts(cx: &App) {
    let fonts: [&'static [u8]; 8] = [
        LATO,
        LATO_BOLD,
        include_bytes!("../fonts/Lato-Italic.ttf"),
        include_bytes!("../fonts/Lato-BoldItalic.ttf"),
        JETBRAINS_MONO,
        include_bytes!("../fonts/JetBrainsMono-Bold.ttf"),
        include_bytes!("../fonts/JetBrainsMono-Italic.ttf"),
        include_bytes!("../fonts/JetBrainsMono-BoldItalic.ttf"),
    ];
    if let Err(e) = cx.text_system().add_fonts(fonts.into_iter().map(Into::into).collect()) {
        eprintln!("agent-unibrow: fonts not loaded, using the system's: {e}");
    }
}

pub const LATO: &[u8] = include_bytes!("../fonts/Lato-Regular.ttf");
pub const LATO_BOLD: &[u8] = include_bytes!("../fonts/Lato-Bold.ttf");
pub const JETBRAINS_MONO: &[u8] = include_bytes!("../fonts/JetBrainsMono-Regular.ttf");

/// The least used of [`MARKS`], given those in use.
pub fn next_mark(used: impl Iterator<Item = u8>) -> u8 {
    let mut counts = [0usize; MARKS.len()];
    for m in used {
        counts[usize::from(m) % MARKS.len()] += 1;
    }
    (0..MARKS.len()).min_by_key(|i| counts[*i]).unwrap_or(0) as u8
}

/// The background with a little of `color` in it.
pub fn wash(color: u32, active: bool) -> u32 {
    let part = if active { 14 } else { 5 };
    [16, 8, 0].into_iter().fold(0, |out, shift| {
        let channel = |c: u32| (c >> shift) & 0xff;
        out | ((channel(BG) * (100 - part) + channel(color) * part) / 100) << shift
    })
}

// Keep long-form chat text separate from the brighter controls.
pub mod chat {
    pub const BODY: u32 = 0xdadada;
    pub const USER: u32 = 0xeaeaea;
    pub const SECONDARY: u32 = 0xaeaeae;
    pub const LINK: u32 = super::BLUE;
    pub const SELECTION: u32 = 0x444444;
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

/// `text` on one line as wide as its parent, ending in "…" when it doesn't
/// fit. GPUI's own `truncate` keeps the first layout it makes, which in a
/// row that shrinks is the whole text, so it cuts through a letter instead.
pub fn one_line(text: impl Into<SharedString>) -> gpui::Div {
    let text: SharedString = text.into();
    let text: SharedString = if text.contains(['\n', '\r']) { text.replace(['\n', '\r'], " ").into() } else { text };
    div()
        .relative()
        .w_full()
        .min_w(gpui::px(0.))
        .overflow_hidden()
        // Gives the line its height.
        .child("\u{a0}")
        .child(
            gpui::canvas(
                move |bounds, window, _| {
                    let style = window.text_style();
                    let size = style.font_size.to_pixels(window.rem_size());
                    let mut runs = vec![style.to_run(text.len())];
                    let system = window.text_system().clone();
                    let whole = system.shape_line(text.clone(), size, &runs, None);
                    if whole.width <= bounds.size.width {
                        return whole;
                    }
                    let short = system.line_wrapper(style.font(), size).truncate_line(text, bounds.size.width, "…", &mut runs);
                    system.shape_line(short, size, &runs, None)
                },
                |bounds, line, window, cx| {
                    let _ = line.paint(bounds.origin, bounds.size.height, window, cx);
                },
            )
            .absolute()
            .inset_0(),
        )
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marks_are_handed_out_in_turn_and_reused_once_free() {
        assert_eq!(next_mark([].into_iter()), 0);
        assert_eq!(next_mark([0, 1].into_iter()), 2);
        assert_eq!(next_mark([1, 2].into_iter()), 0, "a closed one's color comes back");
        assert_eq!(next_mark([0, 1, 2, 3].into_iter()), 0);
    }

    #[test]
    fn a_wash_stays_dark() {
        for color in MARKS {
            for c in [wash(color, false), wash(color, true)] {
                assert!([16, 8, 0].iter().all(|s| (c >> s) & 0xff < 0x48), "{c:06x}");
            }
            assert_ne!(wash(color, false), wash(color, true));
        }
    }
}
