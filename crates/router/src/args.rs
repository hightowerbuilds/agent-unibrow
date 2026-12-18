//! Checks every rail makes on a tool's input before acting on it.

use serde_json::Value;

/// The input is an object (or nothing) with no fields outside `allowed`.
/// A model that invents a field is told so, instead of having it ignored.
pub fn check_keys(input: &Value, allowed: &[&str]) -> Result<(), String> {
    if !(input.is_object() || input.is_null()) {
        return Err("Invalid input: expected an object".into());
    }
    match input.as_object().and_then(|o| o.keys().find(|k| !allowed.contains(&k.as_str()))) {
        Some(k) => Err(format!("Invalid input: unknown field `{k}`")),
        None => Ok(()),
    }
}

/// The first line of `text`, cut to `max` characters with an ellipsis.
pub fn first_line(text: &str, max: usize) -> String {
    let line = text.lines().next().unwrap_or("");
    if line.chars().count() > max {
        line.chars().take(max.saturating_sub(3)).collect::<String>() + "…"
    } else {
        line.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn check_keys_names_the_unknown_field() {
        assert!(check_keys(&json!({"a": 1}), &["a", "b"]).is_ok());
        assert!(check_keys(&json!({}), &[]).is_ok());
        assert!(check_keys(&Value::Null, &["a"]).is_ok());
        assert_eq!(check_keys(&json!({"a": 1, "zz": 2}), &["a"]), Err("Invalid input: unknown field `zz`".into()));
        assert_eq!(check_keys(&json!("text"), &["a"]), Err("Invalid input: expected an object".into()));
    }

    #[test]
    fn first_line_cuts_long_lines() {
        assert_eq!(first_line("one\ntwo", 90), "one");
        assert_eq!(first_line("", 90), "");
        let long = "x".repeat(200);
        let cut = first_line(&long, 90);
        assert_eq!(cut.chars().count(), 88);
        assert!(cut.ends_with('…'));
        assert_eq!(first_line(&"y".repeat(90), 90).chars().count(), 90);
    }
}
