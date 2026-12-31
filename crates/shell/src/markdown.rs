//! Markdown in the agent's replies, turned into the text that's drawn and
//! the styles over it.
//!
//! Covers what replies use: `**bold**`, `*italic*`, `` `code` ``, fenced
//! code, `#` headings, `-` bullets, `[text](url)` and bare links. The
//! markers are left out of the drawn text, so a selection copies what the
//! user sees. Anything else (tables, quotes) is drawn as written. A marker
//! with no partner, as while a reply is still streaming, is drawn as
//! written too.

use std::ops::Range;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Style {
    pub bold: bool,
    pub italic: bool,
    pub code: bool,
    pub link: bool,
    pub heading: bool,
}

/// Text to draw, the styled parts of it (in order, never overlapping) and
/// its links. Ranges are byte offsets into `text`.
#[derive(Debug, Default, PartialEq)]
pub struct Styled {
    pub text: String,
    pub spans: Vec<(Range<usize>, Style)>,
    pub links: Vec<(Range<usize>, String)>,
}

impl Styled {
    /// Text drawn exactly as given.
    pub fn plain(text: &str) -> Self {
        Self { text: text.to_owned(), ..Default::default() }
    }

    fn push(&mut self, s: &str, style: Style) {
        if s.is_empty() {
            return;
        }
        let start = self.text.len();
        self.text.push_str(s);
        if style == Style::default() {
            return;
        }
        match self.spans.last_mut() {
            Some((range, last)) if *last == style && range.end == start => range.end = self.text.len(),
            _ => self.spans.push((start..self.text.len(), style)),
        }
    }
}

pub fn render(raw: &str) -> Styled {
    let mut out = Styled::default();
    let mut fenced = false;
    let mut first = true;
    for line in raw.split('\n') {
        // The fence lines themselves aren't drawn.
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
            continue;
        }
        if !std::mem::take(&mut first) {
            out.push("\n", Style::default());
        }
        if fenced {
            out.push(line, Style { code: true, ..Default::default() });
            continue;
        }
        let body = line.trim_start();
        let indent = &line[..line.len() - body.len()];
        let hashes = body.bytes().take_while(|b| *b == b'#').count();
        if (1..=6).contains(&hashes) && body[hashes..].starts_with(' ') {
            inline(body[hashes..].trim(), Style { bold: true, heading: true, ..Default::default() }, &mut out);
        } else if let Some(item) = ["- ", "* ", "+ "].iter().find_map(|m| body.strip_prefix(m)) {
            out.push(indent, Style::default());
            out.push("• ", Style::default());
            inline(item, Style::default(), &mut out);
        } else {
            inline(line, Style::default(), &mut out);
        }
    }
    out
}

fn before(src: &str, i: usize) -> Option<char> {
    src[..i].chars().next_back()
}

fn after(src: &str, i: usize) -> Option<char> {
    src[i..].chars().next()
}

/// Where the closing `mark` of an emphasis that opened just before `from`
/// starts, if this is one: something other than a space on the inside of
/// both marks, and for `_`, not in the middle of a word (`snake_case`).
fn closer(src: &str, from: usize, mark: &str) -> Option<usize> {
    let c = mark.as_bytes()[0];
    if after(src, from).is_none_or(char::is_whitespace) {
        return None;
    }
    if c == b'_' && before(src, from - mark.len()).is_some_and(char::is_alphanumeric) {
        return None;
    }
    let mut at = from;
    while let Some(found) = src[at..].find(mark) {
        let j = at + found;
        let end = j + mark.len();
        // A single mark isn't half of a double one.
        let alone = mark.len() > 1 || (src.as_bytes().get(end) != Some(&c) && src.as_bytes()[j - 1] != c);
        let word_ok = c != b'_' || !after(src, end).is_some_and(char::is_alphanumeric);
        if j > from && alone && word_ok && !before(src, j).is_some_and(char::is_whitespace) {
            return Some(j);
        }
        at = j + 1;
        if at >= src.len() {
            break;
        }
    }
    None
}

/// The end of a web address starting at the beginning of `rest`, without
/// the punctuation that ends the sentence around it.
fn url_end(rest: &str) -> usize {
    let end = rest.find(|c: char| c.is_whitespace() || "<>\"`".contains(c)).unwrap_or(rest.len());
    let mut url = &rest[..end];
    loop {
        let trimmed = url.trim_end_matches(['.', ',', ';', ':', '!', '?', '*', '_', '\'', ']']);
        // A closing bracket belongs to the address only if it opened one.
        let trimmed = match trimmed.strip_suffix(')') {
            Some(inner) if inner.matches('(').count() < trimmed.matches(')').count() => inner,
            _ => trimmed,
        };
        if trimmed.len() == url.len() {
            return url.len();
        }
        url = trimmed;
    }
}

fn is_web(url: &str) -> bool {
    (url.starts_with("https://") || url.starts_with("http://")) && !url.contains(char::is_whitespace)
}

/// One line's text with its inline markers applied on top of `style`.
fn inline(src: &str, style: Style, out: &mut Styled) {
    let bytes = src.as_bytes();
    // Start of the text not yet written out.
    let mut lit = 0;
    let mut i = 0;
    while i < src.len() {
        // Every marker is ASCII; the bytes inside other characters pass by.
        if !bytes[i].is_ascii() {
            i += 1;
            continue;
        }
        let rest = &src[i..];
        match bytes[i] {
            b'\\' if bytes.get(i + 1).is_some_and(u8::is_ascii_punctuation) => {
                out.push(&src[lit..i], style);
                lit = i + 1;
                i += 2;
                continue;
            }
            b'`' => {
                let ticks = rest.bytes().take_while(|b| *b == b'`').count();
                let mark = &rest[..ticks];
                if let Some(len) = rest[ticks..].find(mark).filter(|len| *len > 0) {
                    out.push(&src[lit..i], style);
                    out.push(&rest[ticks..ticks + len], Style { code: true, ..style });
                    i += ticks + len + ticks;
                    lit = i;
                    continue;
                }
                i += ticks;
                continue;
            }
            c @ (b'*' | b'_') => {
                let run = rest.bytes().take_while(|b| *b == c).count();
                // Longest first: `***both***`, then `**bold**`, then `*italic*`.
                let found = (1..=run.min(3)).rev().find_map(|n| {
                    let mark = &rest[..n];
                    closer(src, i + n, mark).map(|j| (n, j))
                });
                if let Some((n, j)) = found {
                    out.push(&src[lit..i], style);
                    let inner = Style { bold: style.bold || n >= 2, italic: style.italic || n != 2, ..style };
                    inline(&src[i + n..j], inner, out);
                    i = j + n;
                    lit = i;
                    continue;
                }
                i += run;
                continue;
            }
            b'[' => {
                let link = rest.find("](").and_then(|close| {
                    let url_from = close + 2;
                    let url_len = rest[url_from..].find(')')?;
                    let label = &rest[1..close];
                    let url = &rest[url_from..url_from + url_len];
                    (!label.is_empty() && !label.contains('[') && is_web(url)).then_some((label, url, url_from + url_len + 1))
                });
                if let Some((label, url, len)) = link {
                    out.push(&src[lit..i], style);
                    let start = out.text.len();
                    inline(label, Style { link: true, ..style }, out);
                    out.links.push((start..out.text.len(), url.to_owned()));
                    i += len;
                    lit = i;
                    continue;
                }
            }
            b'h' if (rest.starts_with("https://") || rest.starts_with("http://"))
                && !before(src, i).is_some_and(char::is_alphanumeric) =>
            {
                let len = url_end(rest);
                if rest[..len].len() > "https://".len() {
                    out.push(&src[lit..i], style);
                    let start = out.text.len();
                    out.push(&rest[..len], Style { link: true, ..style });
                    out.links.push((start..out.text.len(), rest[..len].to_owned()));
                    i += len;
                    lit = i;
                    continue;
                }
            }
            _ => {}
        }
        i += 1;
    }
    out.push(&src[lit..], style);
}

#[cfg(test)]
mod tests {
    use super::*;

    const BOLD: Style = Style { bold: true, italic: false, code: false, link: false, heading: false };
    const ITALIC: Style = Style { bold: false, italic: true, code: false, link: false, heading: false };
    const CODE: Style = Style { bold: false, italic: false, code: true, link: false, heading: false };
    const LINK: Style = Style { bold: false, italic: false, code: false, link: true, heading: false };

    /// The styled pieces of the drawn text.
    fn pieces(s: &Styled) -> Vec<(&str, Style)> {
        s.spans.iter().map(|(r, st)| (&s.text[r.clone()], *st)).collect()
    }

    #[test]
    fn markers_are_left_out_and_their_text_styled() {
        let s = render("The total is **$24.50** with *free* shipping (`SKU-9`).");
        assert_eq!(s.text, "The total is $24.50 with free shipping (SKU-9).");
        assert_eq!(pieces(&s), [("$24.50", BOLD), ("free", ITALIC), ("SKU-9", CODE)]);
        let nested = render("**Ships *Friday* from `NYC`**");
        assert_eq!(nested.text, "Ships Friday from NYC");
        assert_eq!(
            pieces(&nested),
            [("Ships ", BOLD), ("Friday", Style { italic: true, ..BOLD }), (" from ", BOLD), ("NYC", Style { code: true, ..BOLD })]
        );
        let both = render("***Sold out***");
        assert_eq!((both.text.as_str(), pieces(&both)), ("Sold out", vec![("Sold out", Style { italic: true, ..BOLD })]));
    }

    #[test]
    fn text_that_only_looks_like_markdown_is_left_alone() {
        for plain in [
            "2 * 3 * 4 = 24",
            "Set snake_case_name and other_name.",
            "An unclosed **marker while streaming",
            "A lone ` tick and a * star",
            "5*",
            "[1] is a footnote, not a link (see below)",
            "| a | b |",
            "",
        ] {
            let s = render(plain);
            assert_eq!(s.text, plain);
            assert!(s.spans.is_empty() && s.links.is_empty(), "{plain}");
        }
        // Markers inside code are code.
        assert_eq!(render("`**not bold**`").text, "**not bold**");
        assert_eq!(render(r"Use \*stars\* literally").text, "Use *stars* literally");
    }

    #[test]
    fn headings_bullets_and_fenced_code() {
        let s = render("## Options\n- **Blue**, $20\n  * nested\n1. first\n\n```sh\ncargo test **x**\n```\nDone");
        assert_eq!(s.text, "Options\n• Blue, $20\n  • nested\n1. first\n\ncargo test **x**\nDone");
        assert_eq!(pieces(&s), [("Options", Style { heading: true, ..BOLD }), ("Blue", BOLD), ("cargo test **x**", CODE)]);
        // A fence still open (the reply is streaming) is code to the end.
        let open = render("Run:\n```\nls -la");
        assert_eq!((open.text.as_str(), pieces(&open)), ("Run:\nls -la", vec![("ls -la", CODE)]));
        // A rule or an emphasis that opens a line is not a bullet.
        assert_eq!(render("---").text, "---");
        assert_eq!(render("**Note** this").text, "Note this");
        assert_eq!(render("#hashtag and # alone").text, "#hashtag and # alone");
    }

    #[test]
    fn links_keep_their_address_and_show_their_label() {
        let s = render("See [the order page](https://shop.test/orders/7?a=1) or https://example.com/a_b_(c). Thanks.");
        assert_eq!(s.text, "See the order page or https://example.com/a_b_(c). Thanks.");
        assert_eq!(pieces(&s), [("the order page", LINK), ("https://example.com/a_b_(c)", LINK)]);
        let urls: Vec<(&str, &str)> = s.links.iter().map(|(r, u)| (&s.text[r.clone()], u.as_str())).collect();
        assert_eq!(
            urls,
            [("the order page", "https://shop.test/orders/7?a=1"), ("https://example.com/a_b_(c)", "https://example.com/a_b_(c)")]
        );
        // Only web addresses become links.
        let other = render("[run](javascript:alert(1)) and (https://x.test/p).");
        assert_eq!(other.links.iter().map(|l| l.1.as_str()).collect::<Vec<_>>(), ["https://x.test/p"]);
        assert!(other.text.starts_with("[run](javascript:alert(1))"));
        // Non-ASCII text around markers keeps its bytes.
        let accents = render("Café **crème** — très *bon*");
        assert_eq!(accents.text, "Café crème — très bon");
        assert_eq!(pieces(&accents), [("crème", BOLD), ("bon", ITALIC)]);
    }
}
