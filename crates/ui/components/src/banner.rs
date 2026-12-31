//! The startup banner: the Miso logo beside the selection details, the sandbox state or warning
//! and any skipped Skill, Mode prompt or agent definition, as lines for terminal history.

use crate::footer::shorten;
use crate::logo::{self, Pose};
use crate::text::{SafeText, width as cells};
use crate::theme::UiTheme;
use miso_core::skills::SkillCatalog;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use std::ops::Range;
use std::path::Path;
use unicode_width::UnicodeWidthStr;

/// The banner's row the logo starts on, under a blank one. It starts at the first column.
const LOGO_ROW: usize = 1;
const DIVIDER: &str = "   \u{2502}";
const DETAIL_GAP: &str = "  ";

/// Shown once in the startup banner: approved shell commands are not sandboxed (ADR-0001).
const UNSANDBOXED_WARNING: &str = "Approved commands run unsandboxed with full OS authority.";

/// Said when the Workspace Root is HOME or one of its parents: they are never trusted.
pub const UNTRUSTABLE_NOTE: &str =
    "Home directory (and its parents) is never trusted: shell calls run read-only.";

/// The load warnings and Sandbox state the banner tells, filled in by the application.
pub struct BannerProps<'a> {
    pub warnings: &'a [BannerWarning<'a>],
    pub sandbox: SandboxNotice<'a>,
    /// The Workspace Root can never be trusted, and a Sandbox is active, so Shell Calls run
    /// read-only.
    pub untrustable: bool,
    /// The columns the logo's rows are fitted to.
    pub width: u16,
}

/// A prompt file or agent definition that was skipped, and why.
pub struct BannerWarning<'a> {
    pub kind: &'a str,
    pub path: &'a Path,
    pub message: &'a str,
}

/// Whether Shell Calls are sandboxed.
pub enum SandboxNotice<'a> {
    /// Sandboxed by this backend.
    On(&'a str),
    Unavailable(&'a str),
    Off,
}

/// What the banner says about Shell Calls: the Sandbox, or that they are not sandboxed.
fn sandbox_line(sandbox: &SandboxNotice<'_>) -> Line<'static> {
    match sandbox {
        SandboxNotice::On(backend) => Line::from(format!("sandbox: {backend} (on)")),
        SandboxNotice::Unavailable(reason) => {
            // The reason comes from the daemon's probe, which prints a command's stderr.
            Line::from(
                SafeText::from_raw(&format!(
                    "Sandbox unavailable ({reason}): shell commands run unsandboxed with full OS authority."
                ))
                .as_str()
                .to_string(),
            )
        }
        SandboxNotice::Off => Line::from(UNSANDBOXED_WARNING),
    }
}

/// `path` in `room` cells: whole when it fits, else `…` and the last folders that fit, or the end
/// of the last one when not even that does.
fn fit_path(path: &str, room: usize) -> String {
    if cells(path) <= room {
        return path.to_string();
    }
    let Some(room) = room.checked_sub(1) else {
        return String::new();
    };
    let folders = path.match_indices('/').map(|(at, _)| at);
    let anywhere = path.char_indices().map(|(at, _)| at);
    let tail = folders
        .chain(anywhere)
        .map(|at| &path[at..])
        .find(|tail| cells(tail) <= room)
        .unwrap_or_default();
    format!("…{tail}")
}

/// The logo at rest beside the selection details, with the sandbox state under them: what the
/// banner shows of the Session's selection. `theme_name` is told, `theme` colours the logo. No row
/// of the logo is wider than `width`, so a terminal it is printed to never wraps one.
pub fn header(
    provider: &str,
    model: &str,
    cwd: &str,
    theme_name: &str,
    sandbox: &SandboxNotice<'_>,
    theme: &UiTheme,
    width: u16,
) -> Vec<Line<'static>> {
    const CWD: &str = "cwd: ";
    let width = usize::from(width);
    let mut lines = logo::lines(Pose::REST, theme);
    let logo_width = lines.first().map_or(0, Line::width);
    let room = width.saturating_sub(logo_width + DIVIDER.width() + DETAIL_GAP.len());
    let details = [
        shorten(concat!("version: ", env!("CARGO_PKG_VERSION")), room),
        shorten(&format!("provider: {provider}"), room),
        shorten(&format!("model: {model}"), room),
        match room.checked_sub(CWD.len()) {
            Some(room) => format!("{CWD}{}", fit_path(cwd, room)),
            None => shorten(CWD, room),
        },
        shorten(&format!("theme: {theme_name}"), room),
    ];
    let mut details = details.into_iter();
    for line in &mut lines {
        // A span is a cell of the logo.
        line.spans.truncate(width);
        if width >= logo_width + DIVIDER.width() {
            line.spans.push(Span::raw(DIVIDER));
        }
        if let Some(detail) = details.next().filter(|detail| !detail.is_empty()) {
            line.spans.push(Span::raw(format!("{DETAIL_GAP}{detail}")));
        }
    }
    lines.push(sandbox_line(sandbox));
    lines
}

/// Paints the logo in `pose` over the banner's `shown` rows, the first of which is `area`'s top row.
pub fn paint_logo(
    buffer: &mut Buffer,
    area: Rect,
    shown: Range<usize>,
    pose: Pose,
    theme: &UiTheme,
) {
    for (row, line) in (LOGO_ROW..).zip(logo::lines(pose, theme)) {
        if !shown.contains(&row) {
            continue;
        }
        let y = area.y + (row - shown.start) as u16;
        for (x, span) in (area.left()..area.right()).zip(&line.spans) {
            let cell = &mut buffer[(x, y)];
            cell.reset();
            cell.set_symbol(&span.content).set_style(span.style);
        }
    }
}

/// Whether the cell at `row` and `column` of a view that shows the banner's `shown` rows at its top
/// is one of the logo's.
pub fn is_on_logo(shown: &Range<usize>, row: u16, column: u16) -> bool {
    let row = shown.start + usize::from(row);
    shown.contains(&row) && (LOGO_ROW..LOGO_ROW + logo::ROWS).contains(&row) && column < logo::WIDTH
}

pub fn lines(
    provider: &str,
    model: &str,
    cwd: &str,
    theme_name: &str,
    skills: &SkillCatalog,
    props: &BannerProps<'_>,
    theme: &UiTheme,
) -> Vec<Line<'static>> {
    let mut lines = header(
        provider,
        model,
        cwd,
        theme_name,
        &props.sandbox,
        theme,
        props.width,
    );
    if props.untrustable {
        lines.push(Line::from(UNTRUSTABLE_NOTE));
    }
    lines.extend(skills.diagnostics().iter().map(|diagnostic| {
        Line::from(
            SafeText::from_raw(&format!(
                "Skill {}: {}",
                diagnostic.path.display(),
                diagnostic.message
            ))
            .as_str()
            .to_string(),
        )
    }));
    lines.extend(props.warnings.iter().map(|warning| {
        Line::from(
            SafeText::from_raw(&format!(
                "{} {}: {}",
                warning.kind,
                warning.path.display(),
                warning.message
            ))
            .as_str()
            .to_string(),
        )
    }));
    lines.insert(0, Line::default());
    lines.push(Line::default());
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_logo_is_drawn_beside_the_selection_details() {
        let text = banner_text(SandboxNotice::Off);
        let logo: Vec<String> = logo::lines(Pose::REST, &UiTheme::default())
            .iter()
            .map(Line::to_string)
            .collect();
        let details = [
            format!("  version: {}", env!("CARGO_PKG_VERSION")),
            "  provider: openai".to_string(),
            "  model: gpt".to_string(),
            "  cwd: .".to_string(),
            "  theme: default".to_string(),
            String::new(),
            String::new(),
        ];

        let expected: Vec<String> = logo
            .iter()
            .zip(details)
            .map(|(logo, detail)| format!("{logo}   \u{2502}{detail}"))
            .collect();
        assert_eq!(text[LOGO_ROW..LOGO_ROW + 7], expected);
        assert_eq!(text[0], "");
    }

    #[test]
    fn no_row_of_the_logo_is_wider_than_the_window() {
        let header = |width| {
            header(
                "a-long-provider-name",
                "a-long-model-name",
                "/Users/me/code/\u{732b}\u{732b}/banner",
                "default",
                &SandboxNotice::Off,
                &UiTheme::default(),
                width,
            )
        };
        let whole = header(u16::MAX);
        for width in 1..=120 {
            let rows = header(width);
            assert_eq!(rows.len(), whole.len());
            for (row, whole) in rows[..7].iter().zip(&whole) {
                assert!(row.width() <= usize::from(width), "{width}: {row}");
                // Only the details give way, until the logo itself has no room.
                let logo = usize::from(width).min(35);
                assert_eq!(row.spans[..logo], whole.spans[..logo], "{width}");
            }
        }
        assert_eq!(header(120), whole);
    }

    #[test]
    fn a_long_path_keeps_its_last_folders() {
        let path = "/Users/me/code/miso";
        for (room, fitted) in [
            (19, path),
            (18, "…/me/code/miso"),
            (14, "…/me/code/miso"),
            (13, "…/code/miso"),
            (6, "…/miso"),
            (5, "…miso"),
            (3, "…so"),
            (1, "…"),
            (0, ""),
        ] {
            assert_eq!(fit_path(path, room), fitted, "{room}");
        }
        // Two cells each.
        assert_eq!(fit_path("/a/\u{732b}\u{732b}", 4), "…\u{732b}");
    }

    #[test]
    fn painting_the_logo_covers_only_the_rows_shown() {
        let theme = UiTheme::default();
        let area = Rect::new(2, 1, 20, 3);
        let mut buffer = Buffer::empty(Rect::new(0, 0, 40, 6));

        // Banner rows 6 and 7 show, the last two of the logo, above a row of something else.
        paint_logo(&mut buffer, area, 6..8, Pose::REST, &theme);

        let rows = logo::lines(Pose::REST, &theme);
        let mut expected = Buffer::empty(buffer.area);
        for (y, row) in [(1, &rows[5]), (2, &rows[6])] {
            for (x, span) in (2..22).zip(&row.spans) {
                expected[(x, y)]
                    .set_symbol(&span.content)
                    .set_style(span.style);
            }
        }
        assert_eq!(buffer, expected);
    }

    #[test]
    fn only_the_logos_visible_cells_are_on_it() {
        let whole = 0..10;
        assert!(!is_on_logo(&whole, 0, 0), "the blank row over it");
        assert!(is_on_logo(&whole, 1, 0));
        assert!(is_on_logo(&whole, 7, 34));
        assert!(!is_on_logo(&whole, 7, 35), "the divider's side");
        assert!(!is_on_logo(&whole, 8, 0), "the row under it");

        let scrolled = 6..10;
        assert!(is_on_logo(&scrolled, 1, 0));
        assert!(!is_on_logo(&scrolled, 2, 0));
        assert!(!is_on_logo(&(3..3), 0, 0), "scrolled away");
    }

    #[test]
    fn a_skill_that_failed_to_load_is_named_in_the_banner() {
        let root = tempfile::tempdir().unwrap();
        let skills =
            miso_core::test_support::skill_catalog(root.path(), &[("broken", "name: wrong\n")]);

        let text: Vec<String> = lines(
            "openai",
            "gpt",
            ".",
            "default",
            &skills,
            &BannerProps {
                warnings: &[],
                sandbox: SandboxNotice::Off,
                untrustable: false,
                width: u16::MAX,
            },
            &UiTheme::default(),
        )
        .iter()
        .map(|line| {
            line.spans
                .iter()
                .map(|span| span.content.as_ref())
                .collect()
        })
        .collect();

        assert!(
            text.iter()
                .any(|line| line.contains("Skill") && line.contains("broken")),
            "{text:?}"
        );
    }

    #[test]
    fn skipped_prompt_files_and_agent_definitions_are_named_in_the_banner() {
        let warnings = [
            BannerWarning {
                kind: "Mode prompt",
                path: Path::new("prompts/broken.md"),
                message: "unreadable",
            },
            BannerWarning {
                kind: "Agent",
                path: Path::new("agents/bad.md"),
                message: "unknown field `model_name`",
            },
        ];

        let text: Vec<String> = lines(
            "openai",
            "gpt",
            ".",
            "default",
            &SkillCatalog::default(),
            &BannerProps {
                warnings: &warnings,
                sandbox: SandboxNotice::Off,
                untrustable: false,
                width: u16::MAX,
            },
            &UiTheme::default(),
        )
        .iter()
        .map(|line| {
            line.spans
                .iter()
                .map(|span| span.content.as_ref())
                .collect()
        })
        .collect();

        assert!(
            text.iter()
                .any(|line| line == "Mode prompt prompts/broken.md: unreadable"),
            "{text:?}"
        );
        assert!(
            text.iter()
                .any(|line| line.starts_with("Agent agents/bad.md: unknown field")),
            "{text:?}"
        );
    }

    fn banner_text(sandbox: SandboxNotice) -> Vec<String> {
        banner_text_for(sandbox, false)
    }

    fn banner_text_for(sandbox: SandboxNotice, untrustable: bool) -> Vec<String> {
        lines(
            "openai",
            "gpt",
            ".",
            "default",
            &SkillCatalog::default(),
            &BannerProps {
                warnings: &[],
                sandbox,
                untrustable,
                width: u16::MAX,
            },
            &UiTheme::default(),
        )
        .iter()
        .map(|line| {
            line.spans
                .iter()
                .map(|span| span.content.as_ref())
                .collect()
        })
        .collect()
    }

    #[test]
    fn an_active_sandbox_is_named_with_its_backend_and_mode() {
        let on = banner_text(SandboxNotice::On("seatbelt"));
        assert!(
            on.iter().any(|line| line == "sandbox: seatbelt (on)"),
            "{on:?}"
        );
        let bwrap = banner_text(SandboxNotice::On("bubblewrap"));
        assert!(
            bwrap.iter().any(|line| line == "sandbox: bubblewrap (on)"),
            "{bwrap:?}"
        );
        // Shell Calls are contained, so the unsandboxed warning would be false.
        assert!(
            !on.iter().any(|line| line.contains("unsandboxed")),
            "{on:?}"
        );
    }

    #[test]
    fn an_unavailable_sandbox_warns_with_the_reason_and_that_commands_run_unsandboxed() {
        let text = banner_text(SandboxNotice::Unavailable("bwrap was not found on PATH"));
        assert!(
            text.iter().any(|line| line.contains("unavailable")
                && line.contains("bwrap was not found on PATH")
                && line.contains("unsandboxed")),
            "{text:?}"
        );
        assert!(
            !text.iter().any(|line| line.starts_with("sandbox:")),
            "{text:?}"
        );
    }

    #[test]
    fn with_the_sandbox_off_the_unsandboxed_warning_stays() {
        let text = banner_text(SandboxNotice::Off);
        assert!(
            text.iter()
                .any(|line| line == "Approved commands run unsandboxed with full OS authority."),
            "{text:?}"
        );
    }

    #[test]
    fn an_untrustable_root_is_explained_in_one_line() {
        let text = banner_text_for(SandboxNotice::On("seatbelt"), true);
        assert_eq!(
            text.iter().filter(|line| *line == UNTRUSTABLE_NOTE).count(),
            1,
            "{text:?}"
        );
        let text = banner_text_for(SandboxNotice::On("seatbelt"), false);
        assert!(
            !text.iter().any(|line| line == UNTRUSTABLE_NOTE),
            "{text:?}"
        );
    }
}
