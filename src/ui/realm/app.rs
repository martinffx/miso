//! The App view: the frame as a pure layout over the Screen and the mounted components.
//!
//! It asks each mounted component for its rows ([`Measure`], reached by typed access), runs
//! [`layout::measure`] and draws every `Id` into its band. It holds no state and changes none:
//! a draw writes nothing but its component's own clamp. Full-screen bases (the Agent Inspector,
//! the permissions panel) and a prompt that fills the frame route here as well.

use std::io;

use ratatui::layout::Rect;

use super::components::Composer;
use super::components::agent_blocks::AgentBlocks;
use super::components::config_prompt::ConfigMount;
use super::components::permission_prompt::ApprovalMount;
use super::components::picker::Picker;
use super::components::question_prompt::QuestionMount;
use super::components::stream_section::Stream;
use super::components::todos::Checklist;
use super::layout::{self, Layout, LayoutInputs, Measure, PickerFooter};
use super::terminal::MisoTerminal;
use super::types::{Id, RealmApp};
use crate::ui::store::screen::{Base, PromptKind, Screen};

/// A frame's layout and the rows the prompt asked for before the layout capped them.
pub(super) struct Measured {
    pub layout: Layout,
    /// What the prompt on screen wants, `None` with none.
    pub prompt_wanted: Option<u16>,
    /// The open picker, which takes the Status Bar's place.
    pub picker: Option<PickerFooter>,
}

/// Where each prompt is mounted.
fn prompt_id(kind: PromptKind) -> Id {
    match kind {
        PromptKind::Question => Id::Question,
        PromptKind::Approval => Id::Approval,
        PromptKind::Config => Id::Config,
    }
}

/// The mounted `C` under `id`, asked for its rows; 0 when it is not mounted.
fn rows_of<C: Measure + 'static>(app: &mut RealmApp, id: Id, width: u16, budget: u16) -> u16 {
    app.get_component_mut(&id)
        .and_then(|component| component.as_any_mut().downcast_mut::<C>())
        .map_or(0, |component| component.desired_height(width, budget))
}

/// Rows the shown prompt wants at `width`, asked once a frame (wrapping is the costly part).
pub(super) fn prompt_rows(
    app: &mut RealmApp,
    prompt: Option<PromptKind>,
    width: u16,
) -> Option<u16> {
    Some(match prompt? {
        PromptKind::Approval => rows_of::<ApprovalMount>(app, Id::Approval, width, 0),
        PromptKind::Question => rows_of::<QuestionMount>(app, Id::Question, width, 0),
        PromptKind::Config => rows_of::<ConfigMount>(app, Id::Config, width, 0),
    })
}

/// What the open picker takes from the layout; a Modal also hides the Composer.
fn picker_footer(app: &mut RealmApp) -> Option<PickerFooter> {
    let picker = app
        .get_component_mut(&Id::Picker)?
        .as_any_mut()
        .downcast_mut::<Picker>()?;
    let body_rows = picker.desired_height(0, 0);
    (body_rows > 0).then(|| PickerFooter {
        modal: picker.is_modal(),
        body_rows,
    })
}

/// The frame's layout at `width` by `height`.
pub(super) fn measure(
    app: &mut RealmApp,
    prompt: Option<PromptKind>,
    (width, height): (u16, u16),
    activity_visible: bool,
) -> Measured {
    let stream_lines = usize::from(rows_of::<Stream>(app, Id::Stream, width, height));
    measure_with_stream(app, prompt, (width, height), activity_visible, stream_lines)
}

/// [`measure`] for a stream of `stream_lines` live lines.
pub(super) fn measure_with_stream(
    app: &mut RealmApp,
    prompt: Option<PromptKind>,
    (width, height): (u16, u16),
    activity_visible: bool,
    stream_lines: usize,
) -> Measured {
    let prompt_wanted = prompt_rows(app, prompt, width);
    let picker = picker_footer(app);
    let inputs = LayoutInputs {
        terminal_height: height,
        composer_lines: usize::from(rows_of::<Composer>(app, Id::Composer, width, height)),
        stream_lines,
        activity_visible,
        picker,
        todo_rows: rows_of::<Checklist>(app, Id::Checklist, width, height),
        prompt_rows: prompt_wanted,
    };
    let layout = layout::measure(inputs, |budget| {
        rows_of::<AgentBlocks>(app, Id::AgentBlocks, width, budget)
    });
    Measured {
        layout,
        prompt_wanted,
        picker,
    }
}

/// Draws one frame of the Screen into `terminal`, whose size is `size`.
pub(super) fn view<T: MisoTerminal>(
    app: &mut RealmApp,
    terminal: &mut T,
    screen: &Screen,
    size: (u16, u16),
    activity_visible: bool,
) -> io::Result<()> {
    let inspecting = matches!(screen.base, Base::Inspector(_));
    terminal.set_inspection(inspecting)?;
    if inspecting {
        return view_inspector(app, terminal, screen.prompt, size);
    }
    let (_, height) = size;
    let measured = measure(app, screen.prompt, size, activity_visible);
    let (metrics, picker) = (measured.layout, measured.picker);
    let prompt_wanted = measured.prompt_wanted.unwrap_or(0);
    let prompt_rows = prompt_wanted.min(layout::PROMPT_MAX_HEIGHT);
    let modal = picker.is_some_and(|picker| picker.modal);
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
        if prompt_fills_frame {
            if let Some(id) = &prompt {
                app.view(id, frame, frame.area());
            }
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
            return;
        }
        let areas = metrics.areas(frame.area());

        app.view(&Id::Stream, frame, areas.stream);
        app.view(&Id::ActivityRow, frame, areas.activity);
        app.view(&Id::Checklist, frame, areas.todos);
        app.view(&Id::AgentBlocks, frame, areas.agents);
        if let Some(id) = &prompt {
            app.view(id, frame, areas.prompt);
        }
        if !modal {
            app.view(&Id::Composer, frame, areas.composer);
        }
        if picker.is_some() {
            app.view(&Id::Picker, frame, areas.status);
        } else {
            app.view(&Id::StatusBar, frame, areas.status);
        }
        app.view(&Id::ModeLine, frame, areas.mode_line);
    })
}

/// The Agent Inspector over the whole frame, with the prompt that is shown in its bottom band.
fn view_inspector<T: MisoTerminal>(
    app: &mut RealmApp,
    terminal: &mut T,
    prompt: Option<PromptKind>,
    (width, height): (u16, u16),
) -> io::Result<()> {
    let wanted = prompt_rows(app, prompt, width);
    terminal.draw_with_height(height, |frame| {
        let area = frame.area();
        app.view(&Id::AgentInspector, frame, area);
        if let Some(kind) = prompt {
            let rows = wanted.unwrap_or(0).min(area.height / 2);
            let at = Rect::new(area.x, area.bottom().saturating_sub(rows), area.width, rows);
            app.view(&prompt_id(kind), frame, at);
        }
    })
}
