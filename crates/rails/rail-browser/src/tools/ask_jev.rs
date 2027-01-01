//! jev_ask: an agent hands questions about pages to Jev, which reads the
//! pages and returns only the passages that answer. The page text never
//! enters the agent's conversation, where it would be paid for again with
//! every later message.

use super::extract::{BgPage, UNTRUSTED, http_url};
use super::*;
use crate::jev::{Jev, NAME};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

const MAX_QUESTIONS: usize = 5;
const MAX_PAGES: usize = 5;
const MAX_QUESTION: usize = 400;
/// Characters of a passage returned.
const MAX_QUOTE: usize = 600;
/// What browser_extract would have returned of a page at most.
const READ_INSTEAD: usize = 20_000;

pub struct AskJev {
    b: Arc<Browser>,
    jev: Arc<OnceLock<Option<Jev>>>,
    /// The user's switch. It counts for agents already running too.
    allowed: Arc<AtomicBool>,
}

/// The tool, for chats whose user has a Jev key. `fixture` is a local
/// stand-in for Jev (tests only).
pub fn ask_jev_tool(bridge: BrowserBridge, allowed: Arc<AtomicBool>, fixture: Option<u16>) -> Arc<dyn Tool> {
    let b = Arc::new(Browser::new(bridge));
    let jev = Arc::new(OnceLock::new());
    if let Some(port) = fixture {
        let _ = jev.set(Some(Jev::local_fixture(port)));
    }
    NotOnAppPages::wrap(Arc::new(AskJev { b: b.clone(), jev, allowed }), b)
}

fn list(input: &Value, key: &str, most: usize) -> Result<Vec<String>, String> {
    let Some(given) = input.get(key).filter(|v| !v.is_null()) else { return Ok(Vec::new()) };
    let all: Option<Vec<String>> =
        given.as_array().and_then(|a| a.iter().map(|v| v.as_str().map(|s| s.trim().to_string())).collect());
    let mut all = all.ok_or_else(|| format!("Invalid input: `{key}` must be a list of text"))?;
    all.retain(|s| !s.is_empty());
    if all.len() > most {
        return Err(format!("Invalid input: at most {most} `{key}` in one call"));
    }
    Ok(all)
}

fn shorten(text: &str) -> String {
    let text = text.replace('\n', " / ");
    if text.chars().count() <= MAX_QUOTE {
        return text;
    }
    text.chars().take(MAX_QUOTE).collect::<String>() + "…"
}

/// Jev's answer in as few words as will do.
///
/// `near`: what the page does say on the subject, for a question it
/// doesn't answer outright. Without it the agent reads the page to be sure.
fn brief(handled: &Handled, near: &[String]) -> (String, bool) {
    if !near.is_empty() {
        let quotes: Vec<String> = near.iter().map(|p| format!("“{}”", shorten(p))).collect();
        return (format!("Not stated outright. What the page says about it: {}", quotes.join(" and ")), true);
    }
    let a = match handled {
        Handled::Page(a) => a,
        Handled::NotForJev(why) => return (format!("No answer: {why}."), false),
        Handled::Answer { text } => return (shorten(text), true),
        Handled::Picks(_) => return ("No answer.".into(), false),
    };
    let sure = a.detail["confidence"].as_f64().map(|p| format!(" ({:.0}% sure)", p * 100.)).unwrap_or_default();
    match (a.status, a.detail["quote"].as_str()) {
        (PageStatus::Supported, Some(quote)) => {
            let lead = ["Yes. ", "No. "].into_iter().find(|l| a.text.starts_with(l)).unwrap_or("");
            (format!("{lead}“{}”{sure}", shorten(quote)), true)
        }
        (PageStatus::NotStated, _) => ("The page doesn't say, and has nothing about it.".into(), true),
        (PageStatus::Overview, _) => (shorten(&a.text), true),
        _ => (shorten(&a.text), false),
    }
}

/// One page's answers.
struct Asked {
    text: String,
    answered: usize,
    /// Characters the agent would have been sent had it read the page.
    spared: usize,
}

/// A page's text, read on this computer. Nothing has been sent yet.
struct Read {
    address: String,
    site: String,
    page: Value,
    /// What makes it private, if it is.
    private: Option<&'static str>,
}

async fn read_page(b: &Browser, url: Option<&str>) -> Result<Read, String> {
    let bg = match url {
        Some(url) => Some(BgPage::open(&b.bridge, url).await?),
        None => None,
    };
    let id = bg.as_ref().map(BgPage::id);
    let page = visible_text_of(&b.bridge, id, jev_sites::PAGE_CHARS).await?;
    // Where the page ended up, not where the agent said it was going.
    let address = page["url"].as_str().unwrap_or_default().to_string();
    let site = browsing::site_of(&address).ok_or("This page isn't a website.")?;
    let private = why_private(&b.bridge, id, &page).await;
    injection::scan(b, id, &address).await;
    Ok(Read { address, site, page, private })
}

/// The user's answer about the private pages among `pages`, all on one card.
/// Without a way to ask, the answer is no.
async fn may_send(pages: &[Result<Read, String>], questions: &[String], ctx: Option<&ToolContext>) -> bool {
    let mut private: Vec<String> =
        pages.iter().flatten().filter_map(|p| p.private.map(|why| format!("{} · {why}", p.site))).collect();
    private.dedup();
    if private.is_empty() {
        return true;
    }
    let Some(ctx) = ctx else { return false };
    let asks: Vec<String> = questions.iter().map(|q| format!("“{}”", shorten(q))).collect();
    ctx.approver
        .approve_request(router::ApprovalRequest {
            tool: "jev_ask",
            description: format!("{}\nTo answer: {}", private.join("\n"), asks.join(" ")),
            reason: format!(
                "{NAME} runs on TypeSafe's servers, so the text of {} would be sent there.",
                if private.len() == 1 { "this page" } else { "these pages" }
            ),
            counterparties: Vec::new(),
            image: None,
            purchase: None,
            kind: router::kind::JEV,
        })
        .await
}

async fn ask_page(jev: &Jev, read: &Read, questions: &[String]) -> Asked {
    let Read { address, site, page, .. } = read;
    let answers = futures::future::join_all(questions.iter().map(|q| async move {
        let handled = jev_sites::answer_from_text(jev, q, site, page).await;
        let direct = match &handled {
            Handled::Page(a) => matches!(a.status, PageStatus::Supported | PageStatus::Overview),
            _ => true,
        };
        let near = if direct { Vec::new() } else { jev_sites::related_passages(jev, q, page).await };
        (handled, near)
    }))
    .await;
    let mut text = format!("{} — {address}\n", page["title"].as_str().unwrap_or("(untitled)"));
    let mut answered = 0;
    for (i, (handled, near)) in answers.iter().enumerate() {
        let (line, ok) = brief(handled, near);
        answered += usize::from(ok);
        text += &format!("{}. {line}\n", i + 1);
    }
    let spared = page["text"].as_str().unwrap_or_default().chars().count().min(READ_INSTEAD);
    Asked { text, answered, spared }
}

impl Tool for AskJev {
    fn name(&self) -> &'static str {
        "jev_ask"
    }
    fn description(&self) -> &'static str {
        "Ask Jev, a fast and cheap reading model, for particular facts on web pages. Jev reads the pages; you get \
         only the passage that answers each question, quoted, so it costs you far fewer tokens than reading them. \
         Without urls it asks about the current page; with urls it loads each in a hidden background page. Every \
         question is asked of every page. Ask short, separate questions that a sentence or table row on the page \
         would answer (\"What does shipping cost?\"). Jev can't summarize, count, compare, or combine facts."
    }
    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "questions": {"type": "array", "items": {"type": "string"}, "minItems": 1, "maxItems": MAX_QUESTIONS},
                "urls": {"type": "array", "items": {"type": "string"}, "maxItems": MAX_PAGES, "description": "Default: the current page."}
            },
            "required": ["questions"],
            "additionalProperties": false
        })
    }
    fn effect(&self) -> Effect {
        Effect::Read
    }
    fn describe_call(&self, input: &Value) -> String {
        let questions = list(input, "questions", usize::MAX).unwrap_or_default();
        let pages = match list(input, "urls", usize::MAX).unwrap_or_default().as_slice() {
            [] => "the page".into(),
            [one] => one.clone(),
            many => format!("{} pages", many.len()),
        };
        format!("Ask {NAME} about {pages}: {}", questions.join(" · "))
    }
    fn call(&self, input: Value) -> BoxFuture<'static, ToolResult> {
        self.run(input, None)
    }
    fn call_with(&self, input: Value, ctx: ToolContext) -> BoxFuture<'static, ToolResult> {
        self.run(input, Some(ctx))
    }
}

impl AskJev {
    fn run(&self, input: Value, ctx: Option<ToolContext>) -> BoxFuture<'static, ToolResult> {
        let (b, jev, allowed) = (self.b.clone(), self.jev.clone(), self.allowed.clone());
        Box::pin(async move {
            check_keys(&input, &["questions", "urls"])?;
            let questions = list(&input, "questions", MAX_QUESTIONS)?;
            if questions.is_empty() {
                return Err("Invalid input: `questions` is required".into());
            }
            if questions.iter().any(|q| q.chars().count() > MAX_QUESTION) {
                return Err(format!("Invalid input: keep each question under {MAX_QUESTION} characters"));
            }
            let urls = list(&input, "urls", MAX_PAGES)?.iter().map(|u| http_url(u)).collect::<Result<Vec<_>, _>>()?;
            let turned_off = || format!("The user turned off asking {NAME}. Read the page yourself (browser_extract).");
            if !allowed.load(Ordering::Relaxed) {
                return Err(turned_off());
            }
            // Finding the key can mean a subprocess.
            let found = tokio::task::spawn_blocking(move || jev.get_or_init(Jev::from_saved_key).clone()).await.ok().flatten();
            let jev = found.ok_or_else(|| format!("No {NAME} key is saved. Read the page yourself (browser_extract)."))?;
            let pages = if urls.is_empty() {
                let st = b.state().await?;
                if let Some(d) = st.dialog {
                    return Err(dialog_notice(&d));
                }
                if let Some(e) = st.load_error {
                    return Err(format!("The page failed to load: {e}"));
                }
                vec![read_page(&b, None).await]
            } else {
                futures::future::join_all(urls.iter().map(|u| read_page(&b, Some(u)))).await
            };
            // Nothing leaves this computer before this answer.
            let send_private = may_send(&pages, &questions, ctx.as_ref()).await;
            if !allowed.load(Ordering::Relaxed) {
                return Err(turned_off());
            }
            let pages = futures::future::join_all(pages.into_iter().map(|read| async {
                match read? {
                    Read { private: Some(why), .. } if !send_private => Err(format!(
                        "this is private ({why}), and the user didn't let {NAME} have it. Nothing was sent. Don't ask \
                         {NAME} about it again; if the task needs it, read it yourself (browser_extract)."
                    )),
                    read => Ok(ask_page(&jev, &read, &questions).await),
                }
            }))
            .await;
            if let [Err(e)] = pages.as_slice() {
                return Err(e.clone());
            }
            let (mut out, mut answered, mut spared) = (String::new(), 0, 0);
            for (i, page) in pages.iter().enumerate() {
                match page {
                    Ok(p) => {
                        out += &p.text;
                        answered += p.answered;
                        spared += p.spared;
                    }
                    Err(e) => out += &format!("{}\nNot read: {e}\n", urls[i]),
                }
                out.push('\n');
            }
            let asked = questions.len() * pages.len();
            if answered < asked {
                out += "For what has no answer, read that page yourself (browser_extract) instead of asking again.\n";
            }
            out += UNTRUSTED;
            // About four characters a token.
            let tokens = spared.saturating_sub(out.chars().count()) / 4;
            let kept = if tokens >= 100 { format!(" · about {tokens} tokens kept out of the chat") } else { String::new() };
            Ok(ToolOutput::text(out, format!("{NAME} answered {answered} of {asked}{kept}")))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(status: PageStatus, text: &str, detail: Value) -> Handled {
        Handled::Page(PageAnswer { text: text.into(), status, asked: true, find: None, detail })
    }

    #[test]
    fn answers_are_short_and_say_when_there_is_none() {
        let yes = page(PageStatus::Supported, "Yes. The Nut page on shop.test says:\n“In stock”", json!({"quote": "In stock\nShips today", "confidence": 0.914}));
        assert_eq!(brief(&yes, &[]), ("Yes. “In stock / Ships today” (91% sure)".into(), true));
        assert_eq!(brief(&page(PageStatus::NotStated, "", json!({})), &[]), ("The page doesn't say, and has nothing about it.".into(), true));
        let unsure = page(PageStatus::Uncertain, "I'm not sure", json!({"confidence": 0.3}));
        assert_eq!(brief(&unsure, &[]), ("I'm not sure".into(), false));
        let near = brief(&unsure, &["No pets\nat all".into()]);
        assert!(near.1 && near.0.ends_with("about it: “No pets / at all”"), "{}", near.0);
        let long = page(PageStatus::Supported, "", json!({"quote": "é".repeat(5000)}));
        assert!(brief(&long, &[]).0.chars().count() < MAX_QUOTE + 10);
        assert!(!brief(&Handled::NotForJev("too long".into()), &[]).1);
    }

    #[tokio::test]
    async fn refuses_before_anything_is_read_or_sent() {
        let (bridge, _requests) = crate::bridge::channel();
        let allowed = Arc::new(AtomicBool::new(false));
        let tool = ask_jev_tool(bridge, allowed, Some(1));
        let at = json!(["https://shop.test/"]);
        for (input, why) in [
            (json!({"questions": []}), "required"),
            (json!({"questions": "one"}), "list of text"),
            (json!({"questions": ["a", "b", "c", "d", "e", "f"]}), "at most 5"),
            (json!({"questions": ["x".repeat(401)]}), "under 400"),
            (json!({"questions": ["a"], "urls": ["file:///etc/passwd"]}), "web address"),
            (json!({"questions": ["a"], "urls": at}), "turned off"),
        ] {
            let error = tool.call(input.clone()).await.err().unwrap_or_default();
            assert!(error.contains(why), "{input}: {error}");
        }
    }

    /// The user at Jev's card.
    struct User {
        says: bool,
        cards: std::sync::Mutex<Vec<router::ApprovalRequest>>,
    }

    impl router::Approver for User {
        fn approve(&self, _: &'static str, _: String, _: String, _: Vec<String>, _: Option<ToolImage>) -> BoxFuture<'static, bool> {
            panic!("only Jev's own card may ask");
        }
        fn approve_request(&self, req: router::ApprovalRequest) -> BoxFuture<'static, bool> {
            self.cards.lock().unwrap().push(req);
            let says = self.says;
            Box::pin(async move { says })
        }
    }

    /// Asks about an open page at `url`. Returns the cards shown, whether
    /// anything reached Jev, and the result. `user` is `None` for a caller
    /// with nobody to ask.
    async fn ask_about(url: &'static str, signed_in: Value, user: Option<bool>) -> (Vec<router::ApprovalRequest>, bool, ToolResult) {
        use crate::bridge::{PageState, Request};
        let (bridge, requests) = crate::bridge::channel();
        tokio::spawn(async move {
            while let Ok(request) = requests.recv().await {
                match request {
                    Request::State { reply, .. } => {
                        let _ = reply.send(Ok(PageState { url: url.into(), ..Default::default() }));
                    }
                    Request::Cdp { method, params, reply, .. } => {
                        let script = params["expression"].as_str().unwrap_or("");
                        let value = if script == private_page::SIGNED_IN_JS {
                            signed_in.clone()
                        } else if script.contains("createTreeWalker") && script.contains("truncated") {
                            json!({"url": url, "title": "Page", "text": "Rent is due on the first.\nBring a pen.", "truncated": false})
                        } else {
                            Value::Null
                        };
                        let _ = reply.send(Ok(match method.as_str() {
                            "Page.getFrameTree" => json!({"frameTree": {"frame": {"id": "main"}}}),
                            "Page.createIsolatedWorld" => json!({"executionContextId": 7}),
                            _ => json!({"result": {"value": value}}),
                        }));
                    }
                    _ => {}
                }
            }
        });
        // Stands in for Jev: notes that it was contacted, and hangs up.
        let jev = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = jev.local_addr().unwrap().port();
        let reached = Arc::new(AtomicBool::new(false));
        let seen = reached.clone();
        tokio::spawn(async move {
            while jev.accept().await.is_ok() {
                seen.store(true, Ordering::SeqCst);
            }
        });
        let tool = ask_jev_tool(bridge, Arc::new(AtomicBool::new(true)), Some(port));
        let input = json!({"questions": ["When is rent due?"]});
        let (cards, result) = match user {
            Some(says) => {
                let user = Arc::new(User { says, cards: Default::default() });
                let result = tool.call_with(input, ToolContext { approver: user.clone() }).await;
                (std::mem::take(&mut *user.cards.lock().unwrap()), result)
            }
            None => (Vec::new(), tool.call(input).await),
        };
        (cards, reached.load(Ordering::SeqCst), result)
    }

    #[tokio::test]
    async fn a_private_page_goes_to_jev_only_if_the_user_says_so() {
        let bank = "https://secure.chase.com/summary";
        let (cards, reached, result) = ask_about(bank, json!(false), Some(false)).await;
        assert!(!reached, "nothing is sent after a no");
        assert!(result.unwrap_err().contains("Nothing was sent"));
        let [card] = cards.as_slice() else { panic!("one card: {cards:?}") };
        assert_eq!(card.kind, router::kind::JEV);
        assert!(card.description.starts_with("secure.chase.com · banking or money\n"), "{}", card.description);
        assert!(card.reason.contains("TypeSafe"));

        let (cards, reached, _) = ask_about(bank, json!(false), Some(true)).await;
        assert!(reached && cards.len() == 1, "sent after a yes");

        let (_, reached, result) = ask_about(bank, json!(false), None).await;
        assert!(!reached && result.is_err(), "nobody to ask means no");
    }

    #[tokio::test]
    async fn only_private_pages_ask() {
        let (cards, reached, _) = ask_about("https://inn.example/rules", json!(false), Some(false)).await;
        assert!(cards.is_empty() && reached, "a public page goes straight to Jev");
        for signed_in in [json!(true), Value::Null] {
            let (cards, reached, _) = ask_about("https://inn.example/rules", signed_in.clone(), Some(false)).await;
            assert!(cards.len() == 1 && !reached, "signed in: {signed_in}");
        }
    }
}
