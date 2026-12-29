use super::*;
use miso_core::config::ThemeName;
use miso_core::skills::SkillCatalog;
use miso_ui_components::banner::{self, BannerProps, SandboxNotice};
use miso_ui_components::logo::{self, Pose, pose_at};
use miso_ui_store::ui::{DisplayMode, TranscriptMode};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tuirealm::event::{MouseButton, MouseEvent, MouseEventKind};

const WIDTH: u16 = 50;
const HEIGHT: u16 = 20;
/// Into the animation where the mouth is open and the cat is up.
const OPEN: Duration = Duration::from_millis(900);
/// A cell of the logo while the banner is at the top, as column and row.
const ON_LOGO: (u16, u16) = (3, 4);

/// Main's transcript in Fullscreen Mode under the banner, on a clock the test moves.
struct Banner {
    viewer: Viewer,
    elapsed: Arc<Mutex<Duration>>,
}

impl Banner {
    fn new() -> Self {
        let mut viewer = viewer();
        let elapsed = Arc::new(Mutex::new(Duration::ZERO));
        let (start, now) = (Instant::now(), Arc::clone(&elapsed));
        let clock: crate::prompt::Clock = Arc::new(move || start + *now.lock().unwrap());
        viewer.transcript =
            Transcript::new(viewer.agent.clone(), viewer.ui.clone()).with_clock(clock);
        {
            let mut ui = viewer.ui.borrow_mut();
            ui.dispatch(UiAction::DisplayMode(DisplayMode::Fullscreen));
            ui.dispatch(UiAction::Resized(WIDTH, HEIGHT));
        }
        viewer.transcript.set_banner(banner::lines(
            "openai",
            "gpt",
            ".",
            "default",
            &SkillCatalog::default(),
            &BannerProps {
                warnings: &[],
                sandbox: SandboxNotice::Off,
                untrustable: false,
                width: u16::MAX,
            },
            miso_ui_components::theme::colors(ThemeName::Default),
        ));
        let mut banner = Self { viewer, elapsed };
        banner.root(banner.viewer.fixture.live.session().clone());
        banner
    }

    fn root(&mut self, root: miso_core::types::Session) {
        self.viewer.fixture.publish(&root);
        let mut agent = self.viewer.agent.borrow_mut();
        agent.drain_inbound();
        agent.pin_root();
    }

    fn at(&mut self, elapsed: Duration) -> Buffer {
        *self.elapsed.lock().unwrap() = elapsed;
        self.draw()
    }

    fn mouse(&mut self, kind: MouseEventKind, (column, row): (u16, u16)) {
        self.viewer.transcript.on(&Event::Mouse(MouseEvent {
            kind,
            modifiers: KeyModifiers::NONE,
            column,
            row,
        }));
    }

    fn click(&mut self, at: (u16, u16)) {
        self.mouse(MouseEventKind::Down(MouseButton::Left), at);
        self.mouse(MouseEventKind::Up(MouseButton::Left), at);
    }

    /// Draws at the start and clicks the logo there.
    fn play(&mut self) {
        self.at(Duration::ZERO);
        self.click(ON_LOGO);
    }

    fn draw(&mut self) -> Buffer {
        self.viewer.transcript.on(&Event::Tick);
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(WIDTH, HEIGHT)).unwrap();
        terminal
            .draw(|frame| self.viewer.transcript.view(frame, frame.area()))
            .unwrap();
        terminal.backend().buffer().clone()
    }

    fn set_mode(&mut self, mode: Option<TranscriptMode>) {
        self.viewer
            .ui
            .borrow_mut()
            .dispatch(UiAction::TranscriptMode(mode));
    }

    fn set_theme(&mut self, name: ThemeName) {
        self.viewer.ui.borrow_mut().dispatch(UiAction::Theme(name));
    }
}

/// Whether `buffer` shows the logo's rows from `first` on in `pose`, from its row `top` down.
fn shows_logo(buffer: &Buffer, top: u16, first: usize, pose: Pose, name: ThemeName) -> bool {
    let rows = logo::lines(pose, miso_ui_components::theme::colors(name));
    rows[first..].iter().zip(top..).all(|(line, y)| {
        line.spans.iter().zip(0..).all(|(span, x)| {
            let cell = &buffer[(x, y)];
            cell.symbol() == span.content
                && cell.fg == span.style.fg.unwrap_or_default()
                && cell.bg == span.style.bg.unwrap_or_default()
        })
    })
}

#[test]
fn a_click_plays_the_cat_once_and_only_its_cells_change() {
    let mut banner = Banner::new();
    let rest = banner.at(Duration::ZERO);
    banner.click(ON_LOGO);
    assert!(shows_logo(&rest, 1, 0, Pose::REST, ThemeName::Default));

    let open = banner.at(OPEN);

    assert!(shows_logo(&open, 1, 0, pose_at(OPEN), ThemeName::Default));
    let changed: Vec<_> = rest
        .diff(&open)
        .into_iter()
        .map(|(x, y, _)| (x, y))
        .collect();
    assert!(!changed.is_empty());
    assert!(
        changed
            .iter()
            .all(|&at| Rect::new(0, 1, 35, 7).contains(at.into())),
        "{changed:?}"
    );

    for seconds in [3, 4, 60] {
        assert_eq!(banner.at(Duration::from_secs(seconds)), rest, "{seconds}");
    }
    banner.click(ON_LOGO);
    let again = banner.at(Duration::from_secs(60) + OPEN);
    assert_eq!(again, open, "a later click plays it again");
}

#[test]
fn the_cat_is_still_until_it_is_clicked() {
    let mut banner = Banner::new();
    let rest = banner.at(Duration::ZERO);
    for ms in (0..6000).step_by(50) {
        assert_eq!(banner.at(Duration::from_millis(ms)), rest, "{ms}");
    }
}

#[test]
fn a_press_that_is_no_click_on_the_logo_plays_nothing() {
    for beside in [(3, 0), (35, 4), (3, 8), (3, 12)] {
        let mut banner = Banner::new();
        banner.at(Duration::ZERO);
        banner.click(beside);
        let shown = banner.at(OPEN);
        assert!(
            shows_logo(&shown, 1, 0, Pose::REST, ThemeName::Default),
            "{beside:?}"
        );
    }

    let mut banner = Banner::new();
    banner.at(Duration::ZERO);
    banner.mouse(MouseEventKind::Down(MouseButton::Left), ON_LOGO);
    banner.mouse(MouseEventKind::Up(MouseButton::Left), (5, 4));
    let shown = banner.at(OPEN);
    assert!(shows_logo(&shown, 1, 0, Pose::REST, ThemeName::Default));
}

#[test]
fn drawing_twice_at_one_time_gives_the_same_buffer() {
    let mut banner = Banner::new();
    banner.play();
    assert_eq!(banner.at(OPEN), banner.draw());
}

#[test]
fn a_theme_change_recolours_the_cat_on_the_next_frame() {
    let mut banner = Banner::new();
    banner.play();

    banner.set_theme(ThemeName::Gruvbox);
    let recoloured = banner.at(OPEN);
    assert!(shows_logo(
        &recoloured,
        1,
        0,
        pose_at(OPEN),
        ThemeName::Gruvbox
    ));

    // Holding still, it follows the theme too.
    banner.set_mode(Some(TranscriptMode::Find));
    banner.draw();
    banner.set_theme(ThemeName::Dracula);
    let held = banner.draw();
    assert!(shows_logo(&held, 1, 0, Pose::REST, ThemeName::Dracula));
}

#[test]
fn the_cat_holds_still_in_find_select_mode_and_a_selection() {
    for mode in [TranscriptMode::Find, TranscriptMode::Select] {
        let mut banner = Banner::new();
        banner.play();
        banner.set_mode(Some(mode));

        let held = banner.at(OPEN);

        assert!(
            held.content.iter().take(usize::from(WIDTH) * 8).eq(banner
                .at(Duration::ZERO)
                .content
                .iter()
                .take(usize::from(WIDTH) * 8)),
            "{mode:?}"
        );
        assert!(shows_logo(&held, 1, 0, Pose::REST, ThemeName::Default));
    }

    let mut banner = Banner::new();
    banner.play();
    banner.mouse(MouseEventKind::Down(MouseButton::Left), (0, 8));
    banner.mouse(MouseEventKind::Drag(MouseButton::Left), (10, 8));
    assert_eq!(
        banner
            .viewer
            .ui
            .borrow()
            .select(miso_ui_store::ui::transcript_mode),
        Some(TranscriptMode::Selection)
    );
    let held = banner.at(OPEN);
    assert!(shows_logo(&held, 1, 0, Pose::REST, ThemeName::Default));
}

#[test]
fn a_partly_scrolled_banner_paints_only_its_visible_rows() {
    let mut banner = Banner::new();
    let mut root = banner.viewer.fixture.live.session().clone();
    root.turns_mut_for_test().push(transcript("answer", 14));
    banner.root(root);
    banner.at(Duration::ZERO);
    banner.click((3, 0));
    let buffer = banner.at(OPEN);
    let rows = |buffer: &Buffer| -> Vec<String> {
        buffer
            .content
            .chunks(usize::from(WIDTH))
            .map(|row| row.iter().map(|cell| cell.symbol()).collect())
            .collect()
    };
    let shown = rows(&buffer);
    // Some of the logo has scrolled off the top, and the rest is painted there.
    let first = (1..7)
        .find(|&first| shows_logo_rows(&buffer, first, pose_at(OPEN)))
        .unwrap_or_else(|| panic!("{shown:?}"));
    assert!(first > 0);
    assert!(
        shown.iter().any(|row| row.contains("answer line 14")),
        "{shown:?}"
    );
}

/// Whether the logo's rows from `first` on are at the top of `buffer`.
fn shows_logo_rows(buffer: &Buffer, first: usize, pose: Pose) -> bool {
    shows_logo(buffer, 0, first, pose, ThemeName::Default)
}

#[test]
fn a_subagents_view_has_no_cat() {
    let mut banner = Banner::new();
    let child = banner.viewer.list("transcript", 3);
    banner.viewer.open(child.id());
    let before = banner.at(Duration::ZERO);
    banner.click(ON_LOGO);
    assert_eq!(banner.at(OPEN), before);
    assert!(
        !before
            .content
            .iter()
            .any(|cell| cell.symbol() == "\u{2580}")
    );
}
