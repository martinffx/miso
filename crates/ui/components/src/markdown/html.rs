//! Rebuilt Markdown as HTML for rich-text applications. Raw HTML is escaped, only web links are
//! links, and an image is its alt text, so that a paste fetches nothing.
//!
//! Derived from OpenAI Codex, `codex-rs/tui/src/clipboard_html.rs` and `web_destination` of
//! `terminal_hyperlinks.rs` at commit 52baeae2e1 (Apache-2.0, see `LICENSE-CODEX`). Modified for
//! Miso: another link is its label alone, titles are dropped, and fences are not unwrapped, since
//! rebuilt Markdown has none to unwrap.

use pulldown_cmark::{CowStr, Event, Options, Parser, Tag, TagEnd};

/// `markdown` as HTML.
pub fn render_html(markdown: &str) -> String {
    let options = Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TABLES;
    // Whether each open link is one in the HTML.
    let mut links = Vec::new();
    let events = Parser::new_ext(markdown, options).filter_map(|event| {
        Some(match event {
            Event::Html(text) | Event::InlineHtml(text) => Event::Text(text),
            Event::Start(Tag::Image { .. }) | Event::End(TagEnd::Image) => return None,
            Event::Start(Tag::Link {
                link_type,
                dest_url,
                id,
                ..
            }) => {
                let destination = web_destination(&dest_url);
                links.push(destination.is_some());
                Event::Start(Tag::Link {
                    link_type,
                    dest_url: destination?.into(),
                    title: CowStr::Borrowed(""),
                    id,
                })
            }
            Event::End(TagEnd::Link) => {
                return links.pop()?.then_some(Event::End(TagEnd::Link));
            }
            event => event,
        })
    });
    let mut html = String::new();
    pulldown_cmark::html::push_html(&mut html, events);
    html
}

/// `destination` without control characters, if it is an `http` or `https` address with a host.
pub(super) fn web_destination(destination: &str) -> Option<String> {
    let safe: String = destination.chars().filter(|ch| !ch.is_control()).collect();
    let (scheme, rest) = safe.split_once("://")?;
    let web = scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https");
    let host = rest
        .chars()
        .next()
        .is_some_and(|ch| !ch.is_whitespace() && !"/?#\\".contains(ch));
    (web && host).then_some(safe)
}

#[cfg(test)]
mod tests;
