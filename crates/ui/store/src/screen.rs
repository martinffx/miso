//! The Screen: what the UI shows and who receives keys, derived from the published Session and
//! the stores (the permissions panel, the Viewed Agent, the shown prompt, a Modal picker), never
//! stored. A prompt on screen has the keys and replaces the Composer; a Modal picker has the keys
//! and hides it. The Composer has the keys in a Subagent's view as it does in the root,
//! until the Agent List asks for them, which it can only while it shows, or the Transcript is in
//! select mode or finding.

use crate::AgentStore;
use crate::agent::{AgentState, ChildView, WaitingKind, any_child, child, waiting_kind};
use crate::ui::{
    TranscriptMode, UiState, config_open, inspected, list_cursor, modal_picker_open,
    permissions_open, project_servers_open, transcript_mode, trust_open, update_offered,
};
use miso_core::types::Session;
use miso_core::view_state::ListCursor;

/// Which prompt is on screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptKind {
    Approval,
    Question,
    PlanReview,
    Config,
    Trust,
    ProjectServers,
    Update,
}

impl From<WaitingKind> for PromptKind {
    fn from(kind: WaitingKind) -> Self {
        match kind {
            WaitingKind::Approval => Self::Approval,
            WaitingKind::Question => Self::Question,
            WaitingKind::PlanReview => Self::PlanReview,
        }
    }
}

/// What fills the frame under the prompt band.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Base {
    /// The root layout: stream, composer and footer.
    Root,
    /// A Viewed Subagent's view.
    Subagent(uuid::Uuid),
    /// The Usage and Context Panel, retaining the Composer target underneath.
    UsageContext(Option<uuid::Uuid>),
    /// The permissions panel.
    Permissions,
}

/// The Agent List as the Screen sees it. A list with the keys exists only as a list that shows, so
/// no state has the keys while the list is hidden.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentList {
    /// No row is drawn, `main` included: there is nothing to select, or the base does not draw it.
    Hidden,
    Shown,
    /// Shown, and it has asked for the keys. A prompt or a Modal picker still outranks it.
    Focused,
}

/// Who receives keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Keys {
    Composer,
    /// The Agent List: Up and Down move its cursor and Enter views the highlighted agent.
    AgentList,
    UsageContext,
    Permissions,
    /// The Transcript in select mode or find: its cursor moves and marks, or its query is typed.
    Transcript,
    /// A Modal picker: Help, Agents, Models, Modes, Themes or Providers.
    Picker,
    Prompt(PromptKind),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Screen {
    pub base: Base,
    pub prompt: Option<PromptKind>,
    pub keys: Keys,
    pub agent_list: AgentList,
    /// Whether a Modal picker is open: it also hides the Composer.
    pub modal_picker: bool,
}

impl Screen {
    /// The Subagent whose view is the base, `None` for main: the agent the Composer writes to.
    pub fn viewed(&self) -> Option<uuid::Uuid> {
        match self.base {
            Base::UsageContext(viewed) => viewed,
            Base::Subagent(child) => Some(child),
            Base::Root | Base::Permissions => None,
        }
    }

    /// Gives the keys to the Transcript's select mode or find, when it `takes_keys`, where the
    /// Composer or the Agent List would have them: a prompt, a Modal and the permissions panel
    /// outrank it.
    fn with_transcript_keys(mut self, takes_keys: bool) -> Self {
        if takes_keys && matches!(self.keys, Keys::Composer | Keys::AgentList) {
            self.keys = Keys::Transcript;
        }
        self
    }

    /// Whether the prompt takes the whole frame. A Plan Review always does, over any base and at
    /// any size. Another prompt does over the root layout when the layout leaves it `room` rows,
    /// fewer than it needs (`min_rows`, or the `wanted` rows if that is less), so what it asks
    /// about could not be read; over another base it keeps its bottom band.
    pub fn prompt_fills_frame(&self, room: u16, min_rows: u16, wanted: u16) -> bool {
        match self.prompt {
            Some(PromptKind::PlanReview) => true,
            Some(_) => self.base == Base::Root && room < min_rows.min(wanted),
            None => false,
        }
    }
}

/// Selector: the prompt shown over the base. What the Agent waits on comes first (the head
/// session's approvals, then its question), then the Config Prompt when it is open, then the
/// Trust Prompt, then the Project Servers Prompt, which is asked after it, then the Update
/// Prompt.
pub(crate) fn shown_prompt(
    waiting: Option<WaitingKind>,
    config_open: bool,
    trust_open: bool,
    project_servers_open: bool,
    update_open: bool,
) -> Option<PromptKind> {
    waiting
        .map(PromptKind::from)
        .or(config_open.then_some(PromptKind::Config))
        .or(trust_open.then_some(PromptKind::Trust))
        .or(project_servers_open.then_some(PromptKind::ProjectServers))
        .or(update_open.then_some(PromptKind::Update))
}

/// Whether the Agent List draws a row for `view`: a Subagent still working, or the Viewed Agent
/// or the highlighted one whatever its state. The one rule that drawing, navigation and the
/// Screen agree on.
pub fn listed(view: &ChildView, viewed: Option<uuid::Uuid>, cursor: Option<ListCursor>) -> bool {
    let id = view.session().id();
    view.outcome().is_none() || viewed == Some(id) || cursor == Some(ListCursor::Child(id))
}

/// Selector: the row the Agent List's cursor is on, `None` unless the list has asked for the
/// keys. A cursor on a Subagent the root no longer lists is on the Viewed Agent.
pub fn highlighted(agent: &AgentState, ui: &UiState) -> Option<ListCursor> {
    match list_cursor(ui)? {
        ListCursor::Child(id) if child(agent, id).is_none() => Some(ListCursor::on(inspected(ui))),
        cursor => Some(cursor),
    }
}

/// Selector: whether the Agent List shows, that is, has a row for a Subagent.
fn shows_list(agent: &AgentState, viewed: Option<uuid::Uuid>, cursor: Option<ListCursor>) -> bool {
    any_child(agent, |view| listed(view, viewed, cursor))
}

/// Selector: the Screen for the published Session (`None` before the first publish), the child
/// being viewed, whether the permissions panel is open, the shown prompt, whether a
/// Modal picker is open, whether the Agent List shows and whether it asked for the keys. A
/// view of a child the Session no longer lists is the root. The permissions panel is drawn
/// without the list.
pub(crate) fn screen(
    session: Option<&Session>,
    inspecting: Option<uuid::Uuid>,
    permissions_open: bool,
    prompt: Option<PromptKind>,
    modal_picker: bool,
    (list_shown, list_asked): (bool, bool),
) -> Screen {
    let base = match inspecting {
        _ if permissions_open => Base::Permissions,
        Some(child) if lists_child(session, child) => Base::Subagent(child),
        _ => Base::Root,
    };
    let agent_list = match (list_shown && base != Base::Permissions, list_asked) {
        (false, _) => AgentList::Hidden,
        (true, false) => AgentList::Shown,
        (true, true) => AgentList::Focused,
    };
    let keys = match (prompt, base) {
        (Some(kind), _) => Keys::Prompt(kind),
        (None, _) if modal_picker => Keys::Picker,
        (None, Base::Permissions) => Keys::Permissions,
        (None, Base::UsageContext(_)) => Keys::UsageContext,
        (None, Base::Root | Base::Subagent(_)) if agent_list == AgentList::Focused => {
            Keys::AgentList
        }
        (None, Base::Root | Base::Subagent(_)) => Keys::Composer,
    };
    Screen {
        base,
        prompt,
        keys,
        agent_list,
        modal_picker,
    }
}

/// Selector: the Screen the Agent Store's pinned Session and the UI Store's facts make.
pub fn current(agent: &AgentStore, ui: &UiState) -> Screen {
    let prompt = shown_prompt(
        waiting_kind(agent.state()),
        config_open(ui),
        trust_open(ui),
        project_servers_open(ui),
        // A stopped Daemon takes no answer.
        update_offered(ui).is_some() && !agent.is_stopped(),
    );
    let viewed = inspected(ui);
    if ui.usage_context.is_some() {
        return Screen {
            base: Base::UsageContext(viewed.filter(|id| lists_child(agent.root(), *id))),
            prompt,
            keys: prompt.map_or(Keys::UsageContext, Keys::Prompt),
            agent_list: AgentList::Hidden,
            modal_picker: false,
        };
    }
    let cursor = highlighted(agent.state(), ui);
    screen(
        agent.root(),
        viewed,
        permissions_open(ui),
        prompt,
        modal_picker_open(ui),
        (shows_list(agent.state(), viewed, cursor), cursor.is_some()),
    )
    .with_transcript_keys(matches!(
        transcript_mode(ui),
        Some(TranscriptMode::Select | TranscriptMode::Find)
    ))
}

fn lists_child(session: Option<&Session>, child: uuid::Uuid) -> bool {
    session.is_some_and(|session| session.live().child(child).is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The Agent List neither shows nor asks for the keys.
    const NO_LIST: (bool, bool) = (false, false);

    #[test]
    fn the_shown_prompt_is_what_waits_then_config() {
        let table = [
            (None, false, false, None),
            (None, true, false, Some(PromptKind::Config)),
            (None, false, true, Some(PromptKind::Trust)),
            // Config outranks the Trust Prompt.
            (None, true, true, Some(PromptKind::Config)),
            (
                Some(WaitingKind::Approval),
                false,
                false,
                Some(PromptKind::Approval),
            ),
            // An approval arriving while Config or the Trust Prompt is open takes the band.
            (
                Some(WaitingKind::Approval),
                true,
                false,
                Some(PromptKind::Approval),
            ),
            (
                Some(WaitingKind::Approval),
                false,
                true,
                Some(PromptKind::Approval),
            ),
            (
                Some(WaitingKind::Question),
                true,
                true,
                Some(PromptKind::Question),
            ),
        ];
        for (waiting, config_open, trust_open, expected) in table {
            assert_eq!(
                shown_prompt(waiting, config_open, trust_open, false, false),
                expected,
                "{waiting:?} config_open={config_open} trust_open={trust_open}"
            );
        }
    }

    #[test]
    fn nothing_open_is_the_root_with_the_composer_keys() {
        let screen = screen(None, None, false, None, false, NO_LIST);
        assert_eq!(screen.base, Base::Root);
        assert_eq!(screen.prompt, None);
        assert_eq!(screen.keys, Keys::Composer);
    }

    #[test]
    fn a_prompt_has_the_keys_over_any_base() {
        let approval = Some(PromptKind::Approval);
        assert_eq!(
            screen(None, None, false, approval, false, NO_LIST).keys,
            Keys::Prompt(PromptKind::Approval)
        );
        assert_eq!(
            screen(None, None, false, None, false, NO_LIST).keys,
            Keys::Composer
        );
    }

    #[test]
    fn a_question_over_an_open_permissions_panel_is_one_screen() {
        let screen = screen(None, None, true, Some(PromptKind::Question), false, NO_LIST);
        assert_eq!(screen.base, Base::Permissions);
        assert_eq!(screen.prompt, Some(PromptKind::Question));
        assert_eq!(screen.keys, Keys::Prompt(PromptKind::Question));
    }

    #[test]
    fn a_modal_picker_has_the_keys_unless_a_prompt_does() {
        let picker = screen(None, None, false, None, true, NO_LIST);
        assert_eq!(picker.base, Base::Root);
        assert_eq!(picker.keys, Keys::Picker);

        let prompt = Some(PromptKind::Approval);
        assert_eq!(
            screen(None, None, false, prompt, true, NO_LIST).keys,
            Keys::Prompt(PromptKind::Approval)
        );
    }

    #[test]
    fn an_inspector_whose_child_is_not_listed_is_the_root() {
        let screen = screen(
            None,
            Some(uuid::Uuid::new_v4()),
            false,
            None,
            false,
            NO_LIST,
        );
        assert_eq!(screen.base, Base::Root);
        assert_eq!(screen.keys, Keys::Composer);
    }

    #[test]
    fn a_viewed_subagent_has_the_composer_keys_unless_a_prompt_or_modal_does() {
        let mut session = Session::new();
        let listed = crate::test_support::child_with_outcome(&session, "general", None);
        let child = listed.id();
        session.live_mut().put_child(listed);
        let screen =
            |prompt, modal| screen(Some(&session), Some(child), false, prompt, modal, NO_LIST);

        let viewing = screen(None, false);
        assert_eq!(viewing.base, Base::Subagent(child));
        assert_eq!(viewing.viewed(), Some(child));
        assert_eq!(viewing.keys, Keys::Composer);
        assert_eq!(
            screen(Some(PromptKind::Approval), false).keys,
            Keys::Prompt(PromptKind::Approval)
        );
        assert_eq!(screen(None, true).keys, Keys::Picker);
        assert_eq!(
            super::screen(None, None, false, None, false, NO_LIST).viewed(),
            None
        );
        assert_eq!(
            super::screen(None, None, true, None, false, NO_LIST).viewed(),
            None
        );
    }

    #[test]
    fn a_prompt_over_the_root_fills_a_squeezed_frame() {
        for kind in [PromptKind::Approval, PromptKind::Question] {
            let prompt = Some(kind);
            let root = screen(None, None, false, prompt, false, NO_LIST);
            assert!(root.prompt_fills_frame(3, 4, 8));
            assert!(!root.prompt_fills_frame(4, 4, 8));
            assert!(
                !screen(None, None, true, prompt, false, NO_LIST).prompt_fills_frame(0, 4, 8),
                "keeps its bottom band"
            );
        }
        assert!(!screen(None, None, false, None, false, NO_LIST).prompt_fills_frame(0, 4, 0));
    }

    #[test]
    fn a_plan_review_fills_the_frame_over_every_base_whatever_the_room() {
        let review = Some(PromptKind::PlanReview);
        let root = screen(None, None, false, review, false, NO_LIST);
        let subagent = Screen {
            base: Base::Subagent(uuid::Uuid::new_v4()),
            ..root
        };
        let usage = Screen {
            base: Base::UsageContext(None),
            ..root
        };
        let permissions = screen(None, None, true, review, false, NO_LIST);
        for screen in [root, subagent, usage, permissions] {
            assert!(screen.prompt_fills_frame(100, 12, 3), "{:?}", screen.base);
        }
    }

    #[test]
    fn the_agent_list_has_the_keys_only_while_it_shows() {
        let list = |shown, asked| screen(None, None, false, None, false, (shown, asked));

        let focused = list(true, true);
        assert_eq!(focused.keys, Keys::AgentList);
        assert_eq!(focused.agent_list, AgentList::Focused);
        // Showing without asking leaves the keys with the Composer.
        assert_eq!(list(true, false).keys, Keys::Composer);
        assert_eq!(list(true, false).agent_list, AgentList::Shown);
        // Asking for the keys of a list that is hidden gets none.
        let hidden = list(false, true);
        assert_eq!(hidden.keys, Keys::Composer);
        assert_eq!(hidden.agent_list, AgentList::Hidden);
    }

    #[test]
    fn a_prompt_or_a_modal_outranks_the_agent_list_and_the_permissions_panel_hides_it() {
        let asked = (true, true);
        let approval = Some(PromptKind::Approval);
        assert_eq!(
            screen(None, None, false, approval, false, asked).keys,
            Keys::Prompt(PromptKind::Approval)
        );
        assert_eq!(
            screen(None, None, false, None, true, asked).keys,
            Keys::Picker
        );
        let panel = screen(None, None, true, None, false, asked);
        assert_eq!(panel.agent_list, AgentList::Hidden);
        assert_eq!(panel.keys, Keys::Permissions);
    }

    #[test]
    fn select_mode_has_the_keys_under_a_prompt_a_modal_and_the_permissions_panel() {
        let approval = Some(PromptKind::Approval);
        let question = Some(PromptKind::Question);
        let config = Some(PromptKind::Config);
        // Permissions panel, prompt, Modal, Agent List (shown and asked), expected keys.
        let table = [
            (false, None, false, NO_LIST, Keys::Transcript),
            (false, None, false, (true, true), Keys::Transcript),
            (
                false,
                approval,
                false,
                NO_LIST,
                Keys::Prompt(PromptKind::Approval),
            ),
            (
                false,
                question,
                true,
                NO_LIST,
                Keys::Prompt(PromptKind::Question),
            ),
            (
                false,
                config,
                false,
                NO_LIST,
                Keys::Prompt(PromptKind::Config),
            ),
            (false, None, true, NO_LIST, Keys::Picker),
            (true, None, false, NO_LIST, Keys::Permissions),
        ];
        for (permissions, prompt, modal, list, expected) in table {
            let under = screen(None, None, permissions, prompt, modal, list);
            assert_eq!(
                under.with_transcript_keys(true).keys,
                expected,
                "{permissions} {prompt:?} {modal} {list:?}"
            );
            assert_eq!(under.with_transcript_keys(false), under);
        }
    }

    #[test]
    fn a_viewed_subagent_keeps_the_list_keys_it_asked_for() {
        let mut session = Session::new();
        let listed = crate::test_support::child_with_outcome(&session, "general", None);
        let child = listed.id();
        session.live_mut().put_child(listed);

        let screen = screen(
            Some(&session),
            Some(child),
            false,
            None,
            false,
            (true, true),
        );

        assert_eq!(screen.base, Base::Subagent(child));
        assert_eq!(screen.keys, Keys::AgentList);
    }
}
