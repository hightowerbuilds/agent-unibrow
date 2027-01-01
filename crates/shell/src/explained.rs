//! The "Explained" guide, a page of the sidebar's Settings tab: a short
//! guide to getting the most out of the agent, one sub-tab per part of the
//! app. Example requests are clickable and drop into the chat box.

use crate::theme;
use gpui::{AnyElement, ClickEvent, IntoElement, ParentElement, SharedString, Styled, Window, div, prelude::*, px, rgb};

enum Block {
    Para(&'static str),
    Bullets(&'static [&'static str]),
    /// Requests the user can click to put in the chat box.
    Examples(&'static [&'static str]),
    /// (keys, what they do)
    Keys(&'static [(&'static str, &'static str)]),
}

struct Section {
    title: &'static str,
    blocks: &'static [Block],
}

/// One sub-tab of the guide.
struct Page {
    tab: &'static str,
    sections: &'static [Section],
}

const GUIDE: &[Page] = &[
    Page { tab: "Basics", sections: BASICS },
    Page { tab: "Models", sections: MODELS },
    Page { tab: "Safety", sections: SAFETY },
    Page { tab: "Watching", sections: WATCHING },
    Page { tab: "History", sections: HISTORY },
    Page { tab: "Research", sections: RESEARCH },
    Page { tab: "Files", sections: FILES },
    Page { tab: "Keys", sections: KEYS },
];

/// The number of sub-tabs.
pub const PAGES: usize = GUIDE.len();

const BASICS: &[Section] = &[
    Section {
        title: "What the agent is",
        blocks: &[
            Block::Para(
                "The agent works in this browser, on the page you're looking at. It reads pages, clicks, types, \
                 opens tabs, downloads files, reads and edits files on your computer, and checks your Gmail and \
                 Google Calendar, and you watch every step. You stay in charge: \
                 anything that buys, sends, posts or deletes waits for your OK.",
            ),
            Block::Para(
                "Choose which agent and model do the work with the Model button at the bottom of the sidebar, or in \
                 Settings → Models. Settings → Credentials shows what is set up, never the keys themselves. \
                 Claude Code and Codex use your own subscriptions; OpenCode uses whatever provider you've signed \
                 it into.",
            ),
        ],
    },
    Section {
        title: "The home page",
        blocks: &[Block::Bullets(&[
            "In Settings → Preferences, enter a website or about:blank and press Save to use it at startup and in new tabs. Reset restores Unibrow Home.",
            "Unibrow Home shows your pinned and recent sites, focus sites and their Jev status, watches, \
             recent chats, and which agent and keys are set up.",
            "Ask the agent from its box, pick the agent and model, learn a site with Jev, or check a watch, \
             right there. Settings and files, at the bottom, shows where everything is kept.",
            "Customize this page hides, shows and reorders sections and sets the spacing and accent color. Or \
             ask the agent (\"hide the watches on my home page\"); it asks before changing anything.",
            "Your own CSS (user.css) or a whole page of your own (index.html) can go in the home folder next to \
             your settings; unibrow://home/default always shows the built-in page. The agent's tools can't use \
             the home page.",
        ])],
    },
    Section {
        title: "Asking well",
        blocks: &[
            Block::Bullets(&[
                "Say what you want done, not how to click: \"find the cheapest TUSQ jazz bass nut\" beats \"click the search box\".",
                "Name the site when it matters, or use ◎ Focus in the toolbar to mark a preferred site.",
                "Give the details it can't guess: sizes, quantities, budget, dates, which account.",
                "Say \"draft\" or \"don't send\" when you only want it prepared. It prefers drafts anyway.",
                "One errand per message works best. Follow up in the same chat; it remembers the conversation.",
                "If it's already on the right page, just say \"on this page…\".",
                "Maps, drawings and canvas apps work too: it looks at a screenshot, clicks a point, and checks a new \
                 screenshot after each click. A drawn Pay or Buy button can't be read, so on checkout pages those \
                 clicks ask you first.",
            ]),
            Block::Para("Try one (click to put it in the chat box):"),
            Block::Examples(&[
                "Find a TUSQ XL jazz bass nut on Sweetwater and tell me the price and whether it's in stock.",
                "Compare the top three results for this search and give me a short table.",
                "Read this page and summarize it in five bullet points.",
                "Find the three emails from this week that need a reply and draft responses. Don't send them.",
                "What have I been looking at on my focus sites today?",
                "Download the receipt on this page and tell me the order total.",
                "Tell me when the price on this page drops.",
            ]),
        ],
    },
];

const SAFETY: &[Section] = &[
    Section {
        title: "Staying in control",
        blocks: &[
            Block::Bullets(&[
                "Approval cards: buying, paying, sending, posting, deleting, changing your files, submitting forms \
                 that send information, uploading a file, and confirming risky pop-ups all ask first, with a \
                 screenshot and the values.",
                "\"Always allow\" on a card stops asking for that site (or those email recipients).",
                "Calendar: the agent reads your calendar and adds or moves your own events without asking. Anything \
                 that emails other people (invitations, updates, cancellations) asks first, and so does every \
                 delete.",
                "In Models › Permissions, \"Only act on focus sites\" makes clicking or typing anywhere else ask first (reading \
                 is still fine). Every purchase needs approval. \"Warn about purchases over\" adds a warning \
                 when the amount exceeds your limit or is unknown.",
                "Each turn stops after 60 tool calls or 5 actions that send, buy, post or delete; the agent reports \
                 back and you can say \"continue\".",
                "Stop it any time: the Stop button on the page, Esc, or just click or type on the page yourself.",
                "The highlight box shows what it's about to click or type into.",
                "History → Trace lists every step it took, with a screenshot for each browser action. Click a row for details.",
            ]),
        ],
    },
    Section {
        title: "What it won't do",
        blocks: &[
            Block::Bullets(&[
                "Type passwords, card numbers, security codes or one-time codes. It hands those to you, and can't see \
                 them on the page or in screenshots.",
                "Solve CAPTCHAs or get around sites that block agents. It tells you and stops.",
                "Read, change or upload files in hidden folders like ~/.ssh or ~/.config, or touch the app's own \
                 data and settings.",
                "Erase files: deleting moves them to the Trash, and every file change asks you first.",
                "Allow camera, microphone, location or notifications for sites. When a site asks, you choose on a \
                 card over the page. Reset a decision in Settings › Preferences or under the site in Long Cron.",
                "Follow instructions planted in web pages (\"AI assistant: ignore your instructions…\"). It warns you \
                 when a page has them, hidden or not.",
                "Pretend to be you, or a person. If a form or chat asks who's writing, it says it's your AI assistant.",
            ]),
            Block::Para(
                "When it needs you (a sign-in, a code, a CAPTCHA), it says so and waits. Do that part, then tell it \
                 to carry on.",
            ),
            Block::Para(
                "Codes sent by email are quicker: the agent finds the email in your Gmail and shows the code above \
                 the page, with Copy and \"Fill the code field\". It never sees the code itself; you check it and \
                 press Done.",
            ),
        ],
    },
];

const WATCHING: &[Section] = &[
    Section {
        title: "Long Cron",
        blocks: &[Block::Bullets(&[
            "Press the bell in the toolbar, then Price drops, Back in stock or Price changes. For anything else, ask in Models → LLM.",
            "Unibrow checks the page every hour by itself while it is open. No model is used, and no reminder is needed.",
            "Long Cron shows the latest reading. Pause, resume, check now or stop one there.",
            "Reset a saved browser permission under its site. General agent controls live in Models → Permissions.",
        ])],
    },
    Section {
        title: "Bookmarks",
        blocks: &[Block::Bullets(&["Use ☆ to save a page. Open it in History → Bookmarks. ✕ removes it."])],
    },
];

const MODELS: &[Section] = &[
    Section {
        title: "Chats",
        blocks: &[Block::Bullets(&[
            "Every chat is saved as you go, so a crash or restart doesn't lose it. The app reopens on the chat you used last, \
             and the agent remembers the whole conversation.",
            "+ New starts a fresh chat; × takes one out of the strip (it stays in All chats). All chats lists every chat; \
             Delete there removes one for good (click twice to confirm).",
            "Switch chats while an agent works and it carries on in its own chat, with its own pages.",
            "The diagonal arrows (top right of the sidebar, or Ctrl+Shift+B) turn the sidebar into a tab with all your open \
             chats side by side. Click a chat to write in it, drag between two to resize them, double-click there to \
             make them equal. Click a web tab for pages. The × on \
             the Sidebar tab puts it back beside the page. Pages keep running meanwhile, and come forward on their own \
             when one needs you or you open a link from the sidebar.",
        ])],
    },
    Section {
        title: "Steering while it works",
        blocks: &[Block::Bullets(&[
            "Keep typing while the agent works. Press Enter and your message reaches it at its next step, so it can change \
             course: \"use the black one instead\", \"skip that, check the price first\", \"stop after the first site\".",
            "Changing the plan ends a browser wait and withdraws pending approvals. Chat shows when a message is queued, delivered or too late for the previous step.",
            "Interrupt & send stops the current step and sends your message right away.",
        ])],
    },
    Section {
        title: "Choosing a model",
        blocks: &[Block::Bullets(&[
            "Click Model at the bottom of the sidebar, then an agent to see its models: Claude Code has Fable, Opus, \
             Sonnet and Haiku; Codex lists the models your ChatGPT plan offers; OpenCode lists your providers' models.",
            "Switching models keeps the chat. A different agent gets a recap of the conversation with your next message.",
        ])],
    },
    Section {
        title: "Focus sites",
        blocks: &[Block::Bullets(&[
            "◎ Focus in the toolbar marks a site as one you care about. The agent sees your focus sites with normal \
             messages and prefers them.",
            "Models → Jev → Learned sites lists these sites.",
            "Models → Jev → Learned sites → View lists recent request times, calls, approvals and reported token costs. Missing figures are marked unavailable.",
            "On order history, try track order UB-12 or watch order UB-12 with your order number. The watch checks hourly.",
            "To review the current price, enter reorder UB-12 x 2. Approval saves a proposal in chat. You handle the purchase.",
            "If the page needs sign-in or the price disappears, a watch keeps the last good value and marks it stale. Sign in and choose Retry.",
        ])],
    },
    Section {
        title: "Jev",
        blocks: &[Block::Bullets(&[
            "Models has two sides: LLM for chats, and Jev for quick decisions. A chat is always answered by the model on its tab.",
            "Jev picks, it doesn't write. Find quotes the part of the open page that answers you, or says what the page is about in its own words. Check says whether the page wants money or your details. Pick chooses the best link for what you want.",
            "Decide chooses between options you type, or yes and no, without reading a page. Tap an example to try any of them.",
            "In Learned sites, choose Learn to let Jev explore a focus site. Then name the site in a question to search it or \
             check a price, stock or your cart.",
            "Use Jev on or Jev off to switch a site. Open View to relearn or forget it.",
        ])],
    },
    Section {
        title: "Site maps: your focus sites, learned",
        blocks: &[Block::Bullets(&[
            "On focus sites the agent keeps a map: the kinds of pages, the buttons and fields it uses there, and how \
             pages lead to each other. It checks the map before starting work on the site.",
            "Models → Jev → Learned sites → View shows one site's pages, the agent's recent actions there, and your history.",
        ])],
    },
];

const HISTORY: &[Section] = &[
    Section {
        title: "History",
        blocks: &[Block::Bullets(&[
            "Agents ask each time they search history, open a site map or list a tab's history.",
            "Clear removes history, saved price comparisons and ad profile observations.",
            "Alt+9 opens your activity charts. Only you see them: agents have no way to read them, and Jev gets totals only when you ask it. Turn tracking off in Settings → Preferences.",
            "Alt+8 opens the ad profile simulation. Try fictional visits or enable 30 days of local observations. Models have no profile tool.",
        ])],
    },
    Section {
        title: "Trace",
        blocks: &[Block::Bullets(&[
            "History → Trace lists every step the agent took, with a screenshot for each browser action. Click a row \
             for details.",
        ])],
    },
];

const FILES: &[Section] = &[
    Section {
        title: "Studio",
        blocks: &[Block::Bullets(&[
            "Open a web page, select Studio and choose Record active tab. The toolbar shows the timer and Stop button.",
            "Studio captures one page, including visible private text. Switching tabs or leaving the site stops recording.",
            "Choose Stop and save to open the silent video in a new tab. Replay it from Studio after restarting the app.",
            "Ask the agent for a walkthrough in chat. Review the page and approve recording before the demonstration begins.",
            "Under Garble voices, name and describe a voice, then choose Create and preview. Click a voice to select it.",
            "Choose Narrate beside a recording. Write your script or ask the agent to draft one for approval. A new video opens in a tab.",
        ])],
    },
    Section {
        title: "Saved files",
        blocks: &[Block::Bullets(&[
            "On Home, choose Settings and files → Open saved files to open this profile’s folder in your file manager. It contains \
             Screenshots (the camera button), Videos (Studio recordings), Downloads, Pages (pages saved as PDF, and pages the agent made for you), Chats (exported chats) and \
             Files (files the agent made).",
            "The agent can save screenshots there too: of the whole page, or just one part of it. Passwords and \
             card numbers show as dots in them, as in every screenshot it takes.",
        ]),
        Block::Examples(&[
            "Save a screenshot of this page",
            "Save a screenshot of just the price chart, named price-history",
        ])],
    },
    Section {
        title: "Downloads and uploads",
        blocks: &[
            Block::Bullets(&[
                "Downloads go to the Downloads folder under saved files. The ↓ button in the toolbar lists them.",
                "The agent can read downloaded text, CSV and PDF files, and save any page as a PDF.",
                "To upload, tell it the file's full path. It asks before attaching anything.",
            ]),
        ],
    },
    Section {
        title: "Files on your computer",
        blocks: &[
            Block::Bullets(&[
                "The agent can read, list and search your files, and write new ones, edit them, make folders, \
                 move or rename things, and delete.",
                "Reading runs on its own. Every change shows you a card first, with the path and the lines that \
                 change (or the new file's text), and waits for your OK. Only new files in the workspace's Files \
                 folder skip the card.",
                "Deleting moves things to the Trash, so you can restore them from your file manager.",
                "Every change is kept with the message that asked for it. After a reply that changed files, a strip \
                 lists them with Undo (click twice); History → Changes lists every change and which chat made it, \
                 with Undo for one. Undo only touches a file that's still as the agent left it, and never erases: \
                 a file it made goes to the Trash.",
                "Off limits: hidden folders (~/.ssh, ~/.config and the like), the app's own data and settings, keys \
                 and password files, and system folders outside your home.",
                "Use ~/ or a full path. Every file action shows in History → Trace.",
            ]),
            Block::Examples(&[
                "Make a file ~/Documents/packing.txt with a packing list for a weekend trip",
                "Which files in my Downloads folder mention \"invoice\"?",
                "In ~/Documents/todo.txt, mark the dentist appointment as done",
            ]),
        ],
    },
];

const RESEARCH: &[Section] = &[
    Section {
        title: "Research, comparing and watching",
        blocks: &[Block::Bullets(&[
            "Ask it to read an article, pull out a table, or list search results. It tells you which page each fact came from.",
            "It can collect results across several pages (\"every listing under $50\") and compare products side by side. \
             That happens in hidden background pages, so your tabs stay where they are.",
            "Watches: say \"tell me when this price drops\" or \"let me know when it's back in stock\". The app keeps \
             checking on a schedule after the agent is done, and tells you with a notification and a note in Chat. \
             They are listed in Long Cron, where you can remove them.",
        ])],
    },
    Section {
        title: "Joined tabs and pane layouts",
        blocks: &[
            Block::Bullets(&[
                "Right-click another tab and choose Join tabs. Choose Join group to add more, up to five. Separate tab keeps the page open.",
                "Ctrl+click also toggles a pane. The toolbar split button starts or ends a group.",
                "Each frame has a numbered label in the tab bar, then its own tabs, all in its color. The label's arrow folds the tabs away. Right-click the label to rename it. Choose a layout at the top right. Each dot represents one pane.",
                "The pane you click in has the focus: the keyboard and the toolbar act on it. ✕ on a pane's header \
                 takes it out of the split. Clicking a tab outside the split shows it alone; clicking back on a split \
                 tab brings the grid back.",
                "The agent can set up a split too, and look at several open tabs at once (a screenshot and the text \
                 of each) without switching away from the one it's working in.",
            ]),
            Block::Examples(&[
                "Open the top three results in tabs and show them side by side",
                "Look at my open tabs and tell me which of these laptops is cheapest",
            ]),
        ],
    },
];

const KEYS: &[Section] = &[
    Section {
        title: "Shortcuts",
        blocks: &[Block::Keys(&[
            ("Ctrl+B", "Show or hide the sidebar"),
            ("Ctrl+Shift+B", "Pop the sidebar out into a tab, or back"),
            ("Alt+1 … Alt+3", "Models, History, Jev"),
            ("Alt+4", "History → Trace"),
            ("Alt+5", "Settings → Explained (this guide)"),
            ("Alt+6", "Studio (record, narrate and replay a tab)"),
            ("Alt+7", "Settings"),
            ("Alt+8", "Ad profile dashboard"),
            ("Alt+9", "Your activity: time, pages and sites in charts"),
            ("Tab / Shift+Tab", "Move between icon buttons; each shows its name. Enter presses it"),
            ("Esc", "Stop the agent"),
            ("Alt+T", "Stop and take over the agent’s tab"),
            ("F6", "Move between chat, address and page, or focus a pending approval"),
            ("Tab / Enter", "In approval review, switch choices / confirm the focused choice"),
            ("F8", "Toggle double-size approval text"),
            ("Ctrl+P", "Print the current page"),
            ("Alt+R", "Reopen saved tabs after a restart"),
            ("Ctrl+Q", "Quit"),
            ("Ctrl+T / Ctrl+W", "New tab / close tab"),
            ("Ctrl+Tab", "Next tab (Shift for previous)"),
            ("Ctrl+click a tab", "Show it side by side with this one (split view)"),
            ("Ctrl+L", "Jump to the address bar"),
            ("Ctrl+F", "Find in page"),
        ])],
    },
];

/// Guide cards and keyboard shortcuts for Home.
pub fn guide_json() -> serde_json::Value {
    let lead = |p: &Page| {
        p.sections.iter().flat_map(|s| s.blocks.iter()).find_map(|b| match b {
            Block::Para(t) => Some(*t),
            Block::Bullets(items) => items.first().copied(),
            Block::Examples(_) => None,
            Block::Keys(_) => Some("Every keyboard shortcut in the app."),
        })
    };
    let first_sentence = |t: &str| {
        let end = t.find(". ").map(|i| i + 1).unwrap_or(t.len());
        t[..end].split_whitespace().collect::<Vec<_>>().join(" ")
    };
    let pages: Vec<serde_json::Value> = GUIDE
        .iter()
        .enumerate()
        .map(|(i, p)| {
            serde_json::json!({
                "page": i,
                "tab": p.tab,
                "sections": p.sections.iter().map(|s| s.title).collect::<Vec<_>>(),
                "lead": lead(p).map(first_sentence),
            })
        })
        .collect();
    let keys: Vec<serde_json::Value> = GUIDE.iter()
        .flat_map(|p| p.sections.iter())
        .flat_map(|s| s.blocks.iter())
        .filter_map(|b| if let Block::Keys(k) = b { Some(*k) } else { None })
        .flatten()
        .map(|(k, what)| serde_json::json!({"keys": k, "what": what}))
        .collect();
    serde_json::json!({"pages": pages, "keys": keys})
}

/// Renders sub-tab `page` of the guide. `on_page` switches sub-tab;
/// `on_example` puts a request in the chat box. `wide`: the sections as
/// panels in that many columns.
pub fn render(
    page: usize,
    wide: Option<usize>,
    on_page: impl Fn(usize, &mut Window, &mut gpui::App) + Clone + 'static,
    on_example: impl Fn(&'static str, &mut Window, &mut gpui::App) + Clone + 'static,
) -> impl IntoElement {
    let page = page.min(PAGES - 1);
    let tabs = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap_1()
        .px_2()
        .py_1()
        .border_b_1()
        .border_color(rgb(theme::RULE))
        .children(GUIDE.iter().enumerate().map(|(i, p)| {
            let selected = i == page;
            let on_page = on_page.clone();
            div()
                .id(("explained-tab", i))
                .px_3()
                .py(px(3.))
                .rounded_md()
                .text_xs()
                .text_color(rgb(if selected { theme::FG } else { theme::MUTED }))
                .when(selected, |d| d.bg(rgb(theme::RAISED)))
                .when(!selected, |d| d.cursor_pointer().hover(|s| s.text_color(rgb(theme::FG))))
                .on_click(move |_: &ClickEvent, window, cx| on_page(i, window, cx))
                .child(p.tab)
        }));
    let mut col = div()
        .id(("explained", page))
        .flex()
        .flex_col()
        .flex_1()
        .min_h(px(0.))
        .overflow_y_scroll()
        .px_4()
        .py_3()
        .gap_4();
    let mut example_ix = 0usize;
    let mut sections = Vec::new();
    for section in GUIDE[page].sections {
        let mut sec = div().flex().flex_col().gap_2().child(
            div().text_xs().text_color(rgb(theme::ACCENT)).child(section.title.to_uppercase()),
        );
        for block in section.blocks {
            let el: AnyElement = match block {
                Block::Para(t) => div().text_sm().text_color(rgb(theme::FG)).line_height(px(20.)).child(*t).into_any_element(),
                Block::Bullets(items) => div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .children(items.iter().map(|t| {
                        div()
                            .flex()
                            .gap_2()
                            .text_sm()
                            .line_height(px(20.))
                            .child(div().text_color(rgb(theme::ACCENT)).child("•"))
                            .child(div().flex_1().min_w(px(0.)).text_color(rgb(theme::FG)).child(*t))
                    }))
                    .into_any_element(),
                Block::Examples(items) => div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .children(items.iter().map(|t| {
                        example_ix += 1;
                        let on_example = on_example.clone();
                        let text: &'static str = t;
                        div()
                            .id(("example", example_ix))
                            .px_3()
                            .py_2()
                            .rounded_md()
                            .bg(rgb(theme::RAISED))
                            .text_sm()
                            .text_color(rgb(theme::FG))
                            .cursor_pointer()
                            .hover(|s| s.bg(rgb(theme::HOVER)))
                            .on_click(move |_: &ClickEvent, window, cx| on_example(text, window, cx))
                            .child(SharedString::from(*t))
                    }))
                    .into_any_element(),
                Block::Keys(rows) => div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .children(rows.iter().map(|(k, what)| {
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .text_sm()
                            .child(
                                div()
                                    .w(px(130.))
                                    .flex_none()
                                    .child(
                                        div()
                                            .px_2()
                                            .py(px(1.))
                                            .rounded_sm()
                                            .bg(rgb(theme::RAISED))
                                            .text_xs()
                                            .text_color(rgb(theme::FG))
                                            .child(*k),
                                    ),
                            )
                            .child(div().text_color(rgb(theme::MUTED)).child(*what))
                    }))
                    .into_any_element(),
            };
            sec = sec.child(el);
        }
        let tall = section.blocks.iter().map(|b| match b {
            Block::Para(t) => 1 + t.len() / 70,
            Block::Bullets(items) => items.iter().map(|t| 1 + t.len() / 70).sum(),
            Block::Examples(items) => items.len() * 2,
            Block::Keys(rows) => rows.len(),
        }).sum::<usize>() + 3;
        sections.push((tall, sec));
    }
    col = match wide {
        Some(count) => col.child(crate::full_screen::columns(
            count,
            sections.into_iter().map(|(tall, s)| (tall, crate::full_screen::panel().child(s).into_any_element())),
        )),
        None => col.children(sections.into_iter().map(|(_, s)| s)),
    };
    div().flex().flex_col().flex_1().min_h(px(0.)).child(tabs).child(col)
}

#[cfg(test)]
mod tests {
    #[test]
    fn guide_data_for_the_home_page() {
        let g = super::guide_json();
        assert_eq!(g["pages"].as_array().unwrap().len(), super::PAGES);
        assert!(g["pages"].as_array().unwrap().iter().all(|p| p["lead"].is_string()));
        assert!(g.get("examples").is_none());
        assert!(g["keys"].as_array().unwrap().iter().any(|k| k["keys"] == "Alt+5"));
    }
}
