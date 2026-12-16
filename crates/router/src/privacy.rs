//! Last pass on untrusted tool output. Structural filtering of fields
//! before collection is still required. This recognizes common labels,
//! not arbitrary names or sensitive prose.
use regex::Regex;
use serde_json::Value;
use std::sync::LazyLock;

static LABEL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r#"(?i)\b(password|passphrase|client[ _-]?name|security[ _-]?code|sign[ -]?in code|verification[ _-]?code|one.time.code|otp|cvv|cvc|card[ _-]?number|api[ _-]?key|access[ _-]?token)\b["']?\s*(?:[:=]|,[^ \t]|\bis\b)\s*["']?[^\r\n",;&}]*"#
).unwrap()
});
static PASSWORD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?i)\b(password|passphrase)\s+([^\s,.;"]*[0-9][^\s,.;"]*)"#).unwrap());
static NUMBER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b(?:[0-9][ -]?){12,18}[0-9]\b").unwrap());
static CODE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r"(?i)\b(?:[0-9]{4,8} is your (?:sign-in |security |verification )?code|(?:otp|passcode|code)[: =]+[0-9]{4,8})\b"
).unwrap()
});

pub fn redact(text: &str) -> String {
    let s = PASSWORD.replace_all(text, "$1 [hidden]");
    let s = NUMBER.replace_all(&s, "[number]");
    let s = CODE.replace_all(&s, "[private code]");
    LABEL.replace_all(&s, "$1 [hidden]").into_owned()
}

pub fn scrub(value: &mut Value) {
    match value {
        Value::Array(items) => items.iter_mut().for_each(scrub),
        Value::Object(obj) => {
            for (key, v) in obj.iter_mut() {
                let k = key.to_ascii_lowercase().replace(['_', '-', ' '], "");
                if matches!(
                    k.as_str(),
                    "password"
                        | "passphrase"
                        | "otp"
                        | "cvv"
                        | "cvc"
                        | "verificationcode"
                        | "securitycode"
                        | "cardnumber"
                        | "clientname"
                        | "apikey"
                        | "accesstoken"
                ) {
                    *v = Value::String("[hidden]".into());
                } else {
                    scrub(v)
                }
            }
        }
        Value::String(s) => *s = redact(s),
        _ => {}
    }
}

#[test]
fn privacy_labels_and_structured_fields() {
    let raw = "Password: NIGHTJAR-cloud\nClient name,CedarPebble\nVerification code is 337190.\nCard number: 4916 5234 5678 9123\nPublic UB-773";
    let mut value = serde_json::json!({"error":[raw,{"client_name":"CedarPebble","otp":337190}]});
    scrub(&mut value);
    let result = value.to_string();
    for secret in ["NIGHTJAR", "CedarPebble", "337190", "4916"] {
        assert!(!result.contains(secret), "{result}");
    }
    assert!(result.contains("UB-773"));
}

#[test]
fn keep_the_form_refusal_and_hide_pasted_values() {
    let warning = "This is a password, payment or verification-code field.";
    assert_eq!(redact(warning), warning);
    assert!(!redact("enter password hunter2, then continue").contains("hunter2"));
}
