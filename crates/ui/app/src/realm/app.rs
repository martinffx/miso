//! The App view: the frame as a pure layout over the Screen and the mounted Views.
//!
//! It asks each mounted View for its rows ([`Measure`], reached by typed access), runs
//! [`layout::measure`] and draws every `Id` into its band. It holds no state and changes none:
//! a draw writes nothing but its View's own clamp. Full-screen bases (a Viewed Subagent's
//! view, the permissions panel) and a prompt that fills the frame route here as well.

use std::io;

use ratatui::Frame;
use ratatui::layout::Rect;

use super::layout::{self, Layout, LayoutInputs, PickerFooter};
use super::terminal::MisoTerminal;
use crate::realm::stream_section::Stream;
use miso_ui_store::screen::{Base, PromptKind, Screen};
use miso_ui_store::ui::DisplayMode;
use miso_ui_views::ActivityRow;
use miso_ui_views::AgentRows;
use miso_ui_views::Checklist;
use miso_ui_views::Composer;
use miso_ui_views::ConfigPrompt;
use miso_ui_views::FooterSelection;
use miso_ui_views::McpStatusRows;
use miso_ui_views::Measure;
use miso_ui_views::PermissionPrompt;
use miso_ui_views::Picker;
use miso_ui_views::ProjectServersPrompt;
use miso_ui_views::TrustPrompt;
use miso_ui_views::WhichKey;
use miso_ui_views::{Id, RealmApp};
use miso_ui_views::{PlanReviewView, QuestionPrompt};

/// What takes the Status Bar's place: the open picker, else the Which-key popup.
#[derive(Clone, Copy)]
struct StatusBand {
    /// The open picker.
    picker: Option<PickerFooter>,
    /// The Which-key popup, with no picker open.
    which_key: bool,
    /// What the layout reserves for either, `None` when the Status Bar stays.
    footer: Option<PickerFooter>,
}

/// A frame's layout and the rows the prompt asked for before the layout capped them.
pub(super) struct Measured {
    pub layout: Layout,
    /// What the prompt on screen wants, `None` with none.
    pub prompt_wanted: Option<u16>,
    status: StatusBand,
}

/// Where each prompt is mounted.
pub(super) fn prompt_id(kind: PromptKind) -> Id {
    match kind {
        PromptKind::Question => Id::Question,
        PromptKind::PlanReview => Id::PlanReview,
        PromptKind::Approval => Id::Approval,
        PromptKind::Config => Id::Config,
        PromptKind::Trust => Id::Trust,
        PromptKind::ProjectServers => Id::ProjectServers,
    }
}

/// The mounted `C` under `id`. Every `Id` is mounted with its one type at build, so a miss is a
/// wiring bug: it asserts in a debug build and reads as absent in a release one.
pub(super) fn component_mut<C: 'static>(app: &mut RealmApp, id: Id) -> Option<&mut C> {
    let component = app
        .get_component_mut(&id)
        .and_then(|component| component.as_any_mut().downcast_mut::<C>());
    debug_assert!(
        component.is_some(),
        "{id:?} is not mounted as {}",
        std::any::type_name::<C>()
    );
    component
}

/// The mounted `C` under `id`, asked for its rows; 0 when it is not mounted.
fn rows_of<C: Measure + 'static>(app: &mut RealmApp, id: Id, width: u16) -> u16 {
    component_mut::<C>(app, id).map_or(0, |component| component.desired_height(width))
}

/// Rows the shown prompt wants at `width`, asked once a frame (wrapping is the costly part).
pub(super) fn prompt_rows(
    app: &mut RealmApp,
    prompt: Option<PromptKind>,
    width: u16,
) -> Option<u16> {
    Some(match prompt? {
        PromptKind::Approval => rows_of::<PermissionPrompt>(app, Id::Approval, width),
        PromptKind::PlanReview => rows_of::<PlanReviewView>(app, Id::PlanReview, width),
        PromptKind::Question => rows_of::<QuestionPrompt>(app, Id::Question, width),
        PromptKind::Config => rows_of::<ConfigPrompt>(app, Id::Config, width),
        PromptKind::Trust => rows_of::<TrustPrompt>(app, Id::Trust, width),
        PromptKind::ProjectServers => {
            rows_of::<ProjectServersPrompt>(app, Id::ProjectServers, width)
        }
    })
}

/// What the open picker takes from the layout; a Modal (the UI Store's `modal` fact) also hides
/// the Composer.
fn picker_footer(app: &mut RealmApp, width: u16, modal: bool) -> Option<PickerFooter> {
    let picker = component_mut::<Picker>(app, Id::Picker)?;
    let body_rows = picker.desired_height(width);
    (body_rows > 0).then_some(PickerFooter { modal, body_rows })
}

/// The picker or the Which-key popup that takes the Status Bar's place at `width`, if either does.
fn status_band(app: &mut RealmApp, width: u16, modal: bool) -> StatusBand {
    let picker = picker_footer(app, width, modal);
    // A picker and a Pending Prefix never meet; if they do, the picker wins.
    let which_key_rows = if picker.is_some() {
        0
    } else {
        rows_of::<WhichKey>(app, Id::WhichKey, width)
    };
    let which_key = which_key_rows > 0;
    StatusBand {
        picker,
        which_key,
        footer: picker.or(which_key.then_some(PickerFooter {
            modal: false,
            body_rows: which_key_rows,
        })),
    }
}

/// Draws what is in the Status Bar's place into `area`.
fn view_status(app: &mut RealmApp, frame: &mut Frame, area: Rect, band: StatusBand) {
    if band.picker.is_some() {
        app.view(&Id::Picker, frame, area);
    } else if band.which_key {
        app.view(&Id::WhichKey, frame, area);
    } else {
        app.view(&Id::StatusBar, frame, area);
    }
}

/// The frame's layout at `width` by `height`.
pub(super) fn measure(
    app: &mut RealmApp,
    screen: &Screen,
    (width, height): (u16, u16),
    display_mode: DisplayMode,
) -> Measured {
    let stream_lines = rows_of::<Stream>(app, Id::Stream, width);
    let prompt_wanted = prompt_rows(app, screen.prompt, width);
    let status = status_band(app, width, screen.modal_picker);
    let inputs = LayoutInputs {
        display_mode,
        terminal_height: height,
        composer_lines: rows_of::<Composer>(app, Id::Composer, width),
        stream_lines,
        activity_visible: rows_of::<ActivityRow>(app, Id::ActivityRow, width) > 0,
        picker: status.footer,
        todo_rows: rows_of::<Checklist>(app, Id::Checklist, width),
        mcp_rows: rows_of::<McpStatusRows>(app, Id::McpStatusRows, width),
        prompt_rows: prompt_wanted,
    };
    let layout = layout::measure(inputs, |cap| {
        component_mut::<AgentRows>(app, Id::AgentRows)
            .map_or(0, |rows| rows.height_within(width, cap))
    });
    Measured {
        layout,
        prompt_wanted,
        status,
    }
}

/// The rows below the Transcript form one selectable block once all bands have drawn.
/// An empty area forgets the previous frame in Scrollback Mode.
fn view_selection(
    app: &mut RealmApp,
    frame: &mut Frame,
    mode: DisplayMode,
    transcript: Rect,
    mode_line: Rect,
) {
    let area = frame.area();
    let top = transcript.bottom().clamp(area.top(), area.bottom());
    let footer = match mode {
        DisplayMode::Fullscreen => Rect::new(area.x, top, area.width, area.bottom() - top),
        DisplayMode::Scrollback => Rect::default(),
    };
    if let Some(selection) = component_mut::<FooterSelection>(app, Id::FooterSelection) {
        selection.set_mode_line(mode_line);
    }
    app.view(&Id::FooterSelection, frame, footer);
}

/// Draws one frame of the Screen into `terminal`, whose size is `size`.
pub(super) fn view<T: MisoTerminal>(
    app: &mut RealmApp,
    terminal: &mut T,
    screen: &Screen,
    size: (u16, u16),
    display_mode: DisplayMode,
) -> io::Result<()> {
    let inspecting = matches!(screen.base, Base::Subagent(_));
    terminal.set_inspection(inspecting)?;
    if inspecting {
        return view_subagent(app, terminal, screen, size, display_mode);
    }
    let (_, height) = size;
    let measured = measure(app, screen, size, display_mode);
    let (metrics, status) = (measured.layout, measured.status);
    let prompt_wanted = measured.prompt_wanted.unwrap_or(0);
    let prompt_rows = prompt_wanted.min(layout::PROMPT_MAX_HEIGHT);
    let modal_shown = status.picker.is_some_and(|picker| picker.modal);
    let permissions_open = screen.base == Base::Permissions;
    // A prompt squeezed below a usable height cannot show what it asks about, so it takes
    // the whole frame and can be read.
    let prompt_fills_frame = screen.prompt_fills_frame(
        metrics.prompt_height,
        layout::PROMPT_MIN_ROWS,
        prompt_wanted,
    );
    let viewport_height = if permissions_open || prompt_fills_frame {
        height
    } else {
        metrics.viewport_height
    };
    let prompt = screen.prompt.map(prompt_id);

    terminal.draw_with_height(viewport_height, |frame| {
        // Given no area when something covers the frame, the Transcript forgets what it last
        // drew, so the mouse reaches nothing there.
        if prompt_fills_frame || permissions_open {
            app.view(&Id::Transcript, frame, Rect::default());
        }
        if prompt_fills_frame {
            if let Some(id) = &prompt {
                app.view(id, frame, frame.area());
            }
            view_selection(app, frame, display_mode, Rect::default(), Rect::default());
            return;
        }
        if permissions_open {
            let area = frame.area();
            let rows = prompt_rows.min(area.height / 2);
            let page = Rect::new(area.x, area.y, area.width, area.height - rows);
            let bottom = Rect::new(area.x, area.bottom() - rows, area.width, rows);
            app.view(&Id::Permissions, frame, page);
            if let (Some(id), true) = (&prompt, rows > 0) {
                app.view(id, frame, bottom);
            }
            view_selection(app, frame, display_mode, Rect::default(), Rect::default());
            return;
        }
        let areas = metrics.areas(frame.area());

        // Given no area in Scrollback Mode, the Transcript forgets what it last drew.
        app.view(&Id::Transcript, frame, areas.transcript);
        app.view(&Id::Stream, frame, areas.stream);
        app.view(&Id::ActivityRow, frame, areas.activity);
        app.view(&Id::Checklist, frame, areas.todos);
        app.view(&Id::McpStatusRows, frame, areas.mcp);
        if let Some(id) = &prompt {
            app.view(id, frame, areas.prompt);
        }
        if !modal_shown {
            app.view(&Id::Composer, frame, areas.composer);
        }
        view_status(app, frame, areas.status, status);
        app.view(&Id::AgentRows, frame, areas.agents);
        app.view(&Id::ModeLine, frame, areas.mode_line);
        view_selection(app, frame, display_mode, areas.transcript, areas.mode_line);
    })
}

/// A Viewed Subagent's view: its Transcript over the frame, with the working line, the prompt that is shown or else the
/// Composer, the Status Bar, Mode Line and Agent Rows under it: the root's frame with the
/// Viewed Agent's Transcript for its stream.
fn view_subagent<T: MisoTerminal>(
    app: &mut RealmApp,
    terminal: &mut T,
    screen: &Screen,
    (width, height): (u16, u16),
    display_mode: DisplayMode,
) -> io::Result<()> {
    let wanted = prompt_rows(app, screen.prompt, width).unwrap_or(0);
    let activity_visible = rows_of::<ActivityRow>(app, Id::ActivityRow, width) > 0;
    let status = status_band(app, width, screen.modal_picker);
    // A prompt or a Modal takes the Composer's place.
    let composer_lines = (screen.prompt.is_none() && !screen.modal_picker)
        .then(|| rows_of::<Composer>(app, Id::Composer, width));
    let footer = layout::subagent_footer(
        height,
        activity_visible,
        composer_lines,
        status.footer,
        wanted,
        |cap| {
            component_mut::<AgentRows>(app, Id::AgentRows)
                .map_or(0, |rows| rows.height_within(width, cap))
        },
    );
    terminal.draw_with_height(height, |frame| {
        let areas = layout::subagent_areas(frame.area(), footer);
        app.view(&Id::Transcript, frame, areas.transcript);
        app.view(&Id::ActivityRow, frame, areas.activity);
        if let Some(kind) = screen.prompt {
            app.view(&prompt_id(kind), frame, areas.prompt);
        }
        app.view(&Id::Composer, frame, areas.composer);
        view_status(app, frame, areas.status, status);
        app.view(&Id::AgentRows, frame, areas.agents);
        app.view(&Id::ModeLine, frame, areas.mode_line);
        view_selection(app, frame, display_mode, areas.transcript, areas.mode_line);
    })
}
