use super::*;
use miso_ui_components::theme::default_theme;
use test_support::{advance, shows, test_clock};
use tuirealm::event::{Key, KeyEvent, KeyModifiers};

fn tab(key: &'static str, state: TabState) -> PromptTab<&'static str> {
    PromptTab {
        key,
        label: key.to_owned(),
        required_lines: 0,
        banner: None,
        body: vec![BodyLine::strong(format!("body of {key}"))],
        options: ["one", "two", "three"]
            .map(|label| PromptOption {
                label: label.to_owned(),
                description: None,
            })
            .to_vec(),
        state,
    }
}

fn open(keys: &[&'static str]) -> Vec<PromptTab<&'static str>> {
    keys.iter().map(|key| tab(key, TabState::Open)).collect()
}

/// A panel over `keys`, drawn once so it is armed.
fn armed(keys: &[&'static str]) -> PromptPanel<&'static str> {
    let mut panel = PromptPanel::new(ThemeName::default(), system_clock()).without_dwell();
    panel.set_tabs("chip", open(keys));
    panel.arm();
    panel
}

pub(crate) fn press(
    panel: &mut PromptPanel<&'static str>,
    code: Key,
    modifiers: KeyModifiers,
) -> Option<PanelOutcome<&'static str>> {
    panel.on_key(&KeyEvent { code, modifiers })
}

fn tap(panel: &mut PromptPanel<&'static str>, code: Key) -> Option<PanelOutcome<&'static str>> {
    press(panel, code, KeyModifiers::NONE)
}

fn commit(key: &'static str, option: usize) -> Option<PanelOutcome<&'static str>> {
    Some(PanelOutcome::Commit {
        key,
        option,
        note: String::new(),
    })
}

fn screen(panel: &mut PromptPanel<&'static str>, width: u16, height: u16) -> Vec<String> {
    test_support::rows(width, height, |frame| {
        panel.view(frame, frame.area());
    })
}

fn long_body(key: &'static str, lines: usize) -> PromptTab<&'static str> {
    let mut tab = tab(key, TabState::Open);
    tab.body = vec![BodyLine::strong(
        (0..lines)
            .map(|line| format!("command line {line}"))
            .collect::<Vec<_>>()
            .join("\n"),
    )];
    tab
}

/// A tab with `lines` body lines of which the first `required` must be seen before it arms.
fn tab_with(key: &'static str, lines: usize, required: usize) -> PromptTab<&'static str> {
    let mut tab = tab(key, TabState::Open);
    tab.body = vec![BodyLine::strong(
        (0..lines)
            .map(|line| format!("row {line}"))
            .collect::<Vec<_>>()
            .join("\n"),
    )];
    tab.required_lines = required;
    tab
}

mod arming;
mod key_handling;
mod rendering;
