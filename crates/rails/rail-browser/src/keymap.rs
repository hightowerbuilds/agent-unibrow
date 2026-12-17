//! GPUI on Linux exposes the effective XKB layout name but no scancode.
//! Rebuild the reverse map only on a layout change. Prefer unshifted keys
//! over shifted or keypad aliases when a symbol is available twice.
use std::{cell::RefCell, collections::HashMap};
use xkbcommon::xkb;

type Codes = HashMap<char, (i32, bool)>;

thread_local! {
    static CURRENT: RefCell<(String, Codes)> = RefCell::default();
}

fn names(layout: &str) -> Option<(String, String)> {
    let mut section = "";
    let list = std::fs::read_to_string("/usr/share/X11/xkb/rules/evdev.lst").ok()?;
    for line in list.lines() {
        if let Some(kind) = line.strip_prefix("! ") {
            section = kind;
            continue;
        }
        let Some((id, name)) = line.trim().split_once(char::is_whitespace) else {
            continue;
        };
        if section == "layout" && name.trim() == layout {
            return Some((id.to_string(), String::new()));
        }
        if section == "variant" {
            if let Some((base, desc)) = name.trim().split_once(": ") {
                if desc == layout {
                    return Some((base.to_string(), id.to_string()));
                }
            }
        }
    }
    None
}

fn codes(layout: &str) -> Codes {
    let mut codes = Codes::new();
    let Some((base, variant)) = names(layout) else {
        return codes;
    };
    let ctx = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
    let Some(map) = xkb::Keymap::new_from_names(
        &ctx,
        "evdev",
        "pc105",
        &base,
        &variant,
        None,
        xkb::KEYMAP_COMPILE_NO_FLAGS,
    ) else {
        return codes;
    };
    for level in 0..4 {
        for raw in 8..=255 {
            let code = xkb::Keycode::new(raw);
            if map.key_get_name(code).is_none_or(|name| name.starts_with("KP"))
                || level >= map.num_levels_for_key(code, 0)
            {
                continue;
            }
            for sym in map.key_get_syms_by_level(code, 0, level) {
                if let Some(c) = char::from_u32(xkb::keysym_to_utf32(*sym)).filter(|c| !c.is_control()) {
                    codes.entry(c).or_insert((raw as i32, level % 2 == 1));
                }
            }
        }
    }
    codes
}

pub fn lookup(layout: &str, key: &str) -> Option<(i32, bool)> {
    let mut chars = key.chars();
    let c = chars.next()?;
    if chars.next().is_some() || layout.is_empty() {
        return None;
    }
    CURRENT.with_borrow_mut(|state| {
        if state.0 != layout {
            *state = (layout.to_owned(), codes(layout));
        }
        state.1.get(&c).copied()
    })
}

#[test]
fn active_layout_changes_physical_mapping() {
    assert_eq!(lookup("English (US)", "y"), Some((29, false)));
    assert_eq!(lookup("German", "y"), Some((52, false)));
    assert_eq!(lookup("German", "?"), Some((20, true)));
    assert_eq!(lookup("English (US)", "?"), Some((61, true)));
}
