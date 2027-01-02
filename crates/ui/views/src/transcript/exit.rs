//! What `flush_on_exit` prints: main's whole transcript, under the banner as it was first drawn,
//! at the width and Verbosity in force, whatever the view shows. Turns that are not held are read
//! a page at a time, and each page is printed and dropped.

use super::{Transcript, transcript_props};
use miso_core::types::TurnId;
use miso_ui_components::transcript::cache::{TranscriptCache, TranscriptProps};
use miso_ui_store::agent::Page;
use ratatui::text::Line;
use std::collections::HashSet;
use std::io;
use std::sync::Arc;
use std::time::{Duration, Instant};
use uuid::Uuid;

/// What exit printing says above a transcript whose earlier turns are not loaded.
const EARLIER_HISTORY_MISSING: &str = "Earlier history is missing: it was not loaded.";
/// The longest quitting waits for one page.
const PAGE_WAIT: Duration = Duration::from_secs(5);
/// How often a page that has not come is looked for.
const PAGE_POLL: Duration = Duration::from_millis(2);

impl Transcript {
    /// The rows of the turns held, saying so when earlier ones are missing.
    pub fn exit_rows(&mut self) -> Vec<Line<'static>> {
        let root = &mut self.panes.root;
        transcript_props(&self.agent, &self.ui, None, root)
            .map(|props| held_rows(&mut root.cache, props))
            .unwrap_or_default()
    }

    /// Gives `print` the whole transcript, a part at a time. When the Daemon cannot give the
    /// rest, what is held of it follows, with a line saying what is missing. An error is
    /// `print`'s own.
    pub fn print_exit(
        &mut self,
        print: &mut dyn FnMut(&[Line<'static>]) -> io::Result<()>,
    ) -> io::Result<()> {
        let root = &mut self.panes.root;
        let Some(props) = transcript_props(&self.agent, &self.ui, None, root) else {
            return Ok(());
        };
        let held = &props.session;
        if held.turns().iter().all(|turn| !held.gap_before(turn.id())) {
            return print(&self.exit_rows());
        }
        let session = held.id();
        let mut printed: HashSet<TurnId> = HashSet::new();
        let mut after = None;
        while let Some(page) = self.read_page(session, after) {
            let Some(last) = page.turns.turns().last().map(|turn| turn.id()) else {
                if page.more_after {
                    break;
                }
                return Ok(());
            };
            printed.extend(page.turns.turns().iter().map(|turn| turn.id()));
            let part = TranscriptProps {
                session: page.turns,
                edges: Arc::default(),
                ..props.clone()
            };
            let rows = match after {
                // The first page is under the banner.
                None => self.panes.root.cache.every_row(part),
                Some(_) => below(part),
            };
            print(&rows)?;
            after = Some(last);
            if !page.more_after {
                return Ok(());
            }
        }
        if printed.is_empty() {
            return print(&self.exit_rows());
        }
        let session = props.session.without(&printed);
        if session.turns().is_empty() {
            return Ok(());
        }
        let missing = session.missing_before();
        let mut rows = below(TranscriptProps { session, ..props });
        if missing {
            rows.insert(0, Line::from(EARLIER_HISTORY_MISSING));
        }
        print(&rows)
    }

    /// The turns of `session` after turn `after`, waited for. `None` when they do not come.
    fn read_page(&mut self, session: Uuid, after: Option<TurnId>) -> Option<Page> {
        let id = self.agent.borrow_mut().read_turns(session, after)?;
        let deadline = Instant::now() + PAGE_WAIT;
        loop {
            let mut agent = self.agent.borrow_mut();
            agent.drain_inbound();
            if let Some(answer) = agent.take_page(id) {
                return answer
                    .inspect_err(|reason| tracing::warn!(%reason, "could not read turns"))
                    .ok();
            }
            if Instant::now() >= deadline {
                agent.cancel_read();
                return None;
            }
            drop(agent);
            std::thread::sleep(PAGE_POLL);
        }
    }
}

fn held_rows(cache: &mut TranscriptCache, props: TranscriptProps) -> Vec<Line<'static>> {
    let missing = props.session.missing_before();
    let mut rows = cache.every_row(props);
    if missing {
        rows.insert(0, Line::from(EARLIER_HISTORY_MISSING));
    }
    rows
}

/// The rows of a part that follows another already printed: a blank row apart, as in one layout.
fn below(props: TranscriptProps) -> Vec<Line<'static>> {
    let mut cache = TranscriptCache::default();
    let mut rows = cache.every_row(props);
    if !rows.is_empty() {
        rows.insert(0, Line::default());
    }
    rows
}
