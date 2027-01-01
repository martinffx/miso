//! `miso sessions`: the stored root Sessions, newest first, read straight from the Session Store.
//!
//! Nothing here starts a Daemon. A Daemon would take up the work a stopped one left cut off and
//! could spend tokens, so the listing only reads Session Logs from disk. The Session Picker that
//! `miso --resume` opens with no Session id lists the same rows in the same order.

use chrono::{DateTime, Utc};
use miso_client::SessionEntry;
use miso_core::config::ThemeName;
use miso_core::project::{Project, SessionOrigin};
use miso_core::text::one_line;
use miso_session::SessionStore;
use std::io::{self, IsTerminal, Write};
use std::path::Path;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;
use uuid::Uuid;

/// What a Session with no title shows in the listing.
const NO_TITLE: &str = "(no title)";

/// Which stored Sessions a listing shows.
#[derive(Debug, Clone, Copy)]
pub enum Which<'a> {
    /// The root Sessions launched from this directory.
    Here(&'a Path),
    /// Every Project's root Sessions.
    Everywhere,
}

/// One entry as the listing shows it: plain text safe for a terminal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Parts {
    pub id: String,
    pub recency: String,
    pub title: String,
    pub directory: String,
}

/// Runs `miso sessions`: lists the stored Sessions, and says so on stderr when there are none.
pub fn run(all: bool) -> io::Result<()> {
    let store_root = store_root()?;
    let entries = if all {
        load(&store_root, Which::Everywhere)?
    } else {
        load(&store_root, Which::Here(&std::env::current_dir()?))?
    };
    if entries.is_empty() {
        // `eprintln!` panics when stderr is closed.
        let _ = writeln!(io::stderr(), "{}", empty_message(all));
        return Ok(());
    }
    print(&entries, Utc::now(), all, io::stdout().lock())
}

/// Runs the Session Picker for `miso --resume` with no Session id: it lists the stored Sessions
/// launched from `dir`, newest first, and returns the id of the one the user chose, or `None`
/// when they left: Esc or Ctrl-C, `quit` set by a signal, or the terminal gone.
///
/// It reads the Session Store directly and starts no Daemon, so browsing opens nothing. A
/// directory with no stored Session is a failure rather than an empty picker, and so is a stdin
/// or stdout that is not a terminal: there is nothing to draw on and no keys to read.
pub fn pick(
    dir: &Path,
    theme: ThemeName,
    quit: &std::sync::atomic::AtomicBool,
) -> io::Result<Option<Uuid>> {
    let entries = load(&store_root()?, Which::Here(dir))?;
    if entries.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "No Sessions stored for this directory. Start one with `miso`, or list every \
             directory's Sessions with `miso sessions --all`.",
        ));
    }
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "`miso --resume` with no session id needs a terminal to pick one on: give a session \
             id from `miso sessions`, or run it in a terminal.",
        ));
    }
    let now = Utc::now();
    let rows: Vec<miso_ui::SessionPickerRow> = entries
        .iter()
        .map(|entry| {
            let parts = parts(entry, now);
            miso_ui::SessionPickerRow {
                title: parts.title,
                recency: parts.recency,
            }
        })
        .collect();
    let chosen = miso_ui::pick_session(theme, &rows, quit)?;
    Ok(chosen.and_then(|index| entries.get(index).map(|entry| entry.id)))
}

/// The directory the Session Store sits in: the config file's own directory.
fn store_root() -> io::Result<std::path::PathBuf> {
    miso_core::config::config_path()
        .parent()
        .map(Path::to_path_buf)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "config path has no parent"))
}

/// The stored root Sessions `which` names, newest first.
pub fn load(store_root: &Path, which: Which<'_>) -> io::Result<Vec<SessionEntry>> {
    let listed = match which {
        Which::Here(dir) => store_for(store_root, dir)?.list(),
        Which::Everywhere => SessionStore::list_all(store_root),
    };
    Ok(listed
        .map_err(io::Error::other)?
        .into_iter()
        .filter_map(SessionEntry::from_listed)
        .collect())
}

/// The Session Store of the Project `dir` is in, built as the Daemon builds it.
fn store_for(store_root: &Path, dir: &Path) -> io::Result<SessionStore> {
    let origin = SessionOrigin::from_launch(dir).map_err(io::Error::other)?;
    let project = Project::from_origin(&origin).map_err(io::Error::other)?;
    Ok(SessionStore::from_config_root(
        store_root.to_path_buf(),
        project,
        origin,
    ))
}

/// The id, recency, title and Launch Directory of `entry`, as displayable plain text.
pub fn parts(entry: &SessionEntry, now: DateTime<Utc>) -> Parts {
    Parts {
        id: entry.id.to_string(),
        recency: recency(entry.updated_at, now),
        title: title_of(entry.title.as_deref()),
        directory: one_line(&entry.launch_directory.to_string_lossy()),
    }
}

/// How long before `now` `at` was, in the listing's words. A time after `now` reads "just now".
pub fn recency(at: DateTime<Utc>, now: DateTime<Utc>) -> String {
    const MINUTE: i64 = 60;
    const HOUR: i64 = 60 * MINUTE;
    const DAY: i64 = 24 * HOUR;
    /// Past this, a plain date reads better than a count of days.
    const DAYS_AGO_LIMIT: i64 = 14;

    let seconds = (now - at).num_seconds();
    if seconds < MINUTE {
        "just now".to_string()
    } else if seconds < HOUR {
        format!("{}m ago", seconds / MINUTE)
    } else if seconds < DAY {
        format!("{}h ago", seconds / HOUR)
    } else if seconds < DAYS_AGO_LIMIT * DAY {
        format!("{}d ago", seconds / DAY)
    } else {
        // UTC, as the log stores it: the date a Session was last written has no time zone.
        at.format("%Y-%m-%d").to_string()
    }
}

/// The title as one clean line, or a placeholder when the Session has none.
fn title_of(title: Option<&str>) -> String {
    let text = one_line(title.unwrap_or_default());
    let title = text.trim();
    if title.is_empty() {
        NO_TITLE.to_string()
    } else {
        title.to_string()
    }
}

/// Writes `entries` as column-aligned plain text, without a header: the id, how long ago each was
/// last written, its title and, with `with_directory`, its Launch Directory. Nothing is written
/// for an empty list.
pub fn print(
    entries: &[SessionEntry],
    now: DateTime<Utc>,
    with_directory: bool,
    mut out: impl Write,
) -> io::Result<()> {
    let rows: Vec<Parts> = entries.iter().map(|entry| parts(entry, now)).collect();
    let table: Vec<Vec<&str>> = rows
        .iter()
        .map(|row| {
            if with_directory {
                vec![
                    row.id.as_str(),
                    row.recency.as_str(),
                    row.title.as_str(),
                    row.directory.as_str(),
                ]
            } else {
                vec![row.id.as_str(), row.recency.as_str(), row.title.as_str()]
            }
        })
        .collect();
    write_table(&table, &mut out)?;
    match out.flush() {
        // Whoever read it has seen enough, as with `| head -1`.
        Err(error) if error.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        flushed => flushed,
    }
}

/// Writes `table` with each column padded to its widest cell, two spaces between columns. Every
/// cell is already one safe line, and a column is as wide as its widest cell draws, so wide
/// characters and combined marks line the columns up in a terminal. A reader that has read enough
/// (as with `| head -1`) ends the listing without an error.
fn write_table(table: &[Vec<&str>], mut out: impl Write) -> io::Result<()> {
    let columns = table.first().map_or(0, Vec::len);
    let mut widths = vec![0; columns];
    for row in table {
        for (width, cell) in widths.iter_mut().zip(row) {
            *width = (*width).max(display_width(cell));
        }
    }
    for row in table {
        let mut line = String::new();
        for (index, cell) in row.iter().enumerate() {
            line.push_str(cell);
            if index + 1 < columns {
                let pad = widths[index] - display_width(cell) + 2;
                line.push_str(&" ".repeat(pad));
            }
        }
        if let Err(error) = writeln!(out, "{line}") {
            // Whoever read it has seen enough, as with `| head -1`.
            if error.kind() == io::ErrorKind::BrokenPipe {
                return Ok(());
            }
            return Err(error);
        }
    }
    Ok(())
}

/// The columns `text` takes when drawn, counted by grapheme so a combining mark or an emoji made
/// of several parts counts as the one cell a terminal gives it.
fn display_width(text: &str) -> usize {
    text.graphemes(true).map(UnicodeWidthStr::width).sum()
}

/// What an empty listing says on stderr.
fn empty_message(all: bool) -> &'static str {
    if all {
        "No Sessions stored."
    } else {
        "No Sessions stored for this directory."
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use uuid::Uuid;

    const NEW: &str = "11111111-1111-4111-8111-111111111111";
    const OLD: &str = "22222222-2222-4222-8222-222222222222";

    fn at(text: &str) -> DateTime<Utc> {
        text.parse().expect("a timestamp")
    }

    /// `now` for the tests: every recency below is measured back from it.
    fn now() -> DateTime<Utc> {
        at("2027-01-02T03:04:05Z")
    }

    fn entry(
        id: &str,
        title: Option<&str>,
        directory: &str,
        updated_at: DateTime<Utc>,
    ) -> SessionEntry {
        SessionEntry {
            id: Uuid::parse_str(id).expect("a UUID"),
            launch_directory: PathBuf::from(directory),
            title: title.map(str::to_owned),
            updated_at,
        }
    }

    #[test]
    fn recency_counts_minutes_hours_and_days_back_from_now() {
        let now = now();
        for (ago_seconds, expected) in [
            (0, "just now"),
            (59, "just now"),
            (60, "1m ago"),
            (125, "2m ago"),
            (3_599, "59m ago"),
            (3_600, "1h ago"),
            (3 * 3_600 + 59, "3h ago"),
            (86_399, "23h ago"),
            (86_400, "1d ago"),
            (3 * 86_400, "3d ago"),
            (13 * 86_400, "13d ago"),
        ] {
            let at = now - chrono::Duration::seconds(ago_seconds);
            assert_eq!(recency(at, now), expected, "{ago_seconds}s ago");
        }
    }

    #[test]
    fn recency_shows_a_plain_date_for_old_sessions_and_just_now_for_the_future() {
        let now = now();

        let old = now - chrono::Duration::days(14);
        assert_eq!(recency(old, now), "2026-12-19");
        let future = now + chrono::Duration::minutes(5);
        assert_eq!(recency(future, now), "just now");
    }

    #[test]
    fn a_title_with_no_words_left_shows_the_placeholder() {
        let now = now();
        for title in [None, Some(""), Some("  \n\t ")] {
            let parts = parts(&entry(NEW, title, "/work", now), now);
            assert_eq!(parts.title, NO_TITLE, "{title:?}");
        }
    }

    #[test]
    fn control_characters_leave_titles_and_directories() {
        let now = now();
        let entry = entry(
            NEW,
            Some("hello \u{1b}[31mred\u{1b}[0m\nworld\u{7}\u{0}\u{9b}"),
            "/work\n\u{1b}]0;title\u{7}/here",
            now,
        );

        let parts = parts(&entry, now);

        assert_eq!(parts.title, "hello red world");
        assert_eq!(parts.directory, "/work /here");
        for text in [&parts.title, &parts.directory] {
            assert!(!text.chars().any(char::is_control), "{text:?}");
        }
    }

    #[test]
    fn print_aligns_columns_without_a_header_and_keeps_the_order_given() {
        let now = now();
        let entries = [
            entry(
                NEW,
                Some("the newer one"),
                "/work",
                now - chrono::Duration::seconds(5),
            ),
            entry(OLD, None, "/other", now - chrono::Duration::hours(2)),
        ];

        let text = render(&entries, now, false);

        assert_eq!(
            text,
            "\
11111111-1111-4111-8111-111111111111  just now  the newer one
22222222-2222-4222-8222-222222222222  2h ago    (no title)
"
        );
    }

    #[test]
    fn print_adds_the_directory_column_when_asked() {
        let now = now();
        let entries = [
            entry(
                NEW,
                Some("the newer one"),
                "/work",
                now - chrono::Duration::seconds(5),
            ),
            entry(OLD, None, "/other", now - chrono::Duration::hours(2)),
        ];

        let text = render(&entries, now, true);

        assert_eq!(
            text,
            "\
11111111-1111-4111-8111-111111111111  just now  the newer one  /work
22222222-2222-4222-8222-222222222222  2h ago    (no title)     /other
"
        );
    }

    #[test]
    fn print_aligns_columns_by_display_width_for_wide_and_combined_characters() {
        let now = now();
        // A CJK title is twice as wide as it is long, a combining mark takes no column of its
        // own and an emoji is one wide cell: each row lines up in a terminal column.
        let entries = [
            entry(NEW, Some("日本語のタイトル"), "/work", now),
            entry(OLD, Some("cafe\u{301} au lait"), "/work", now),
            entry(
                "33333333-3333-4333-8333-333333333333",
                Some("👩\u{200d}💻 coding"),
                "/work",
                now,
            ),
        ];

        let text = render(&entries, now, true);

        // The widest title is the CJK one, 16 columns; the others are padded out to it, two
        // spaces before the directory column.
        assert_eq!(
            text,
            "\
11111111-1111-4111-8111-111111111111  just now  日本語のタイトル  /work
22222222-2222-4222-8222-222222222222  just now  cafe\u{301} au lait      /work
33333333-3333-4333-8333-333333333333  just now  👩\u{200d}💻 coding         /work
"
        );
        // Every line has the same drawn width, which is what lines the columns up.
        let widths: Vec<usize> = text.lines().map(display_width).collect();
        assert!(
            widths.windows(2).all(|pair| pair[0] == pair[1]),
            "{widths:?}\n{text}"
        );
    }

    #[test]
    fn print_writes_nothing_for_an_empty_list() {
        let mut out = Vec::new();

        print(&[], now(), true, &mut out).unwrap();

        assert!(out.is_empty());
    }

    #[test]
    fn a_closed_reader_ends_the_listing_without_an_error() {
        let entries = [entry(NEW, Some("a title"), "/work", now())];

        let result = print(&entries, now(), false, Closed);

        assert!(result.is_ok());
    }

    fn render(entries: &[SessionEntry], now: DateTime<Utc>, with_directory: bool) -> String {
        let mut out = Vec::new();
        print(entries, now, with_directory, &mut out).unwrap();
        String::from_utf8(out).unwrap()
    }

    /// A reader that has seen enough: every write fails as a closed pipe does.
    struct Closed;

    impl Write for Closed {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(io::Error::new(io::ErrorKind::BrokenPipe, "closed"))
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
}
