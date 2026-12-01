//! When each named step of `observe_session` runs. A step reads a slice of the Session; it runs
//! when that slice moved between the root the Runtime last observed (`previous`) and the new one,
//! so a publish that moves one slice repeats none of the others. A first root has no previous and
//! moves every slice.
//!
//! A slice is read together with the Session id: a Session with another id moves every slice. The
//! session id and the todo list are reset keys and compare by value (`PartialEq`), never with
//! `Same`, because a false "moved" there visibly loses scroll, selection or the dwell. The other
//! slices compare with `Same`, where a false "moved" only repeats an idempotent step.

use crate::agent::protocol::{
    AcceptedSubmission, Builtin, DecisionRejection, PreparationFailure, PreparationFailureReason,
    ProviderEntry, QuestionId,
};
use crate::agent::types::{PromptFailure, Session};
use crate::identity::{Same, same_map, same_vec, same_vec_by};
use crate::ui::realm::types::SubmissionSource;
use crate::ui::store::agent::{awaiting, is_awaiting, prompt_head};
use crate::ui::store::screen::{PromptKind, waiting_prompt};
use crate::ui::store::turn::{
    SessionTurn, TurnAction, TurnInputs, TurnOverride, TurnState, TurnSummary,
};
use crate::ui::store::ui::{UiAction, config_open, permissions_open};
use crate::ui::store::{AgentStore, ComposerStore, Shared, UiStore};
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

type Children = imbl::Vector<(Uuid, Session)>;

fn children_same(a: &Children, b: &Children) -> bool {
    same_vec_by(a, b, |(id, x), (other, y)| id == other && x.same(y))
}

/// Whether `slice` of `now` is not that of `previous`: another Session, or no previous root.
fn moved<T>(
    previous: Option<&Session>,
    now: &Session,
    slice: impl Fn(&Session) -> T,
    same: impl Fn(&T, &T) -> bool,
) -> bool {
    !previous
        .is_some_and(|previous| previous.id() == now.id() && same(&slice(previous), &slice(now)))
}

/// What the agents step has to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct AgentsMoved {
    /// The children changed: read them (`AgentStore::sync_children`).
    pub children: bool,
    /// The turns or the children changed: record delivered results.
    pub delivery: bool,
}

/// What the shown-prompt step does when what the Agent waits on moved. Focus is re-derived either
/// way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct PromptMove {
    /// A prompt appeared where none was shown: it replaces the Composer, so a picker has nothing
    /// to offer.
    pub closes_picker: bool,
    /// An approval replaced a non-approval: the Checklist goes back to its compact view so the
    /// prompt has room. A question leaves it as it is.
    pub collapses_checklist: bool,
}

/// Shown-prompt step: what to do when the approval or question on screen went from `previous` to
/// `now` (the Config Prompt is not counted), or `None` when it did not move. Unlike the Session
/// steps it is gated on this cursor, because the prompt queue also moves on a decision, a reply
/// or a failure, with no publish.
pub(super) fn prompt_moved(
    previous: Option<PromptKind>,
    now: Option<PromptKind>,
) -> Option<PromptMove> {
    (previous != now).then_some(PromptMove {
        closes_picker: previous.is_none() && now.is_some(),
        collapses_checklist: now == Some(PromptKind::Approval)
            && previous != Some(PromptKind::Approval),
    })
}

/// New-session step: the Session id was replaced. A first Session is not a replacement.
pub(super) fn new_session(previous: Option<&Session>, now: &Session) -> bool {
    previous.is_some_and(|previous| previous.id() != now.id())
}

/// Checklist step: whether the Checklist collapses back to compact and the top, for another
/// Session or cleared todos. The Checklist scrolls itself to the top when the todos are replaced.
pub(super) fn checklist_collapses(previous: Option<&Session>, now: &Session) -> bool {
    match previous {
        None => now.todos().is_empty(),
        Some(previous) if previous.id() != now.id() => true,
        Some(previous) => previous.todos() != now.todos() && now.todos().is_empty(),
    }
}

/// Agents step: launch order and delivery.
pub(super) fn agents(previous: Option<&Session>, now: &Session) -> AgentsMoved {
    let children = moved(
        previous,
        now,
        |s| s.live().children().clone(),
        children_same,
    );
    let turns = moved(
        previous,
        now,
        |s| s.turns().clone(),
        |a, b| same_vec_by(a, b, Arc::ptr_eq),
    );
    AgentsMoved {
        children,
        delivery: children || turns,
    }
}

/// Prompt queue step: the turns or the children changed.
pub(super) fn prompts(previous: Option<&Session>, now: &Session) -> bool {
    agents(previous, now).delivery
}

/// Settle step: the submission outcome moved.
pub(super) fn submission(previous: Option<&Session>, now: &Session) -> bool {
    moved(
        previous,
        now,
        |s| s.live().submission().cloned(),
        |a, b| a.same(b),
    )
}

/// Restorations step: the pending restorations moved.
pub(super) fn restorations(previous: Option<&Session>, now: &Session) -> bool {
    moved(
        previous,
        now,
        |s| s.pending_restorations().clone(),
        same_vec,
    )
}

/// Restore step: the pending restorations moved, or a submission settled or failed this frame.
/// (The Agent closing runs it too, from the close handler.)
pub(super) fn restore(previous: Option<&Session>, now: &Session, settled: bool) -> bool {
    settled || restorations(previous, now)
}

/// Prompt failures step: the root's prompt failures or the children moved.
pub(super) fn prompt_failures(previous: Option<&Session>, now: &Session) -> bool {
    moved(
        previous,
        now,
        |s| s.live().prompt_failures().clone(),
        same_map,
    ) || moved(
        previous,
        now,
        |s| s.live().children().clone(),
        children_same,
    )
}

/// Error step, first half: the preparation batch (the root's epoch and failures, or a child)
/// moved.
pub(super) fn preparation(previous: Option<&Session>, now: &Session) -> bool {
    moved(
        previous,
        now,
        |s| {
            let live = s.live();
            (
                live.preparation_epoch(),
                live.preparation_failures().clone(),
            )
        },
        |(epoch, failures), (other, others)| epoch == other && same_vec(failures, others),
    ) || moved(
        previous,
        now,
        |s| s.live().children().clone(),
        children_same,
    )
}

/// Error and hold release steps: the turn summary's inputs moved. A child's progress is none of
/// them.
pub(super) fn turn_inputs(previous: Option<&Session>, now: &Session) -> bool {
    !previous.is_some_and(|previous| TurnInputs::of(previous).holds_for(now))
}

/// What the steps remember between frames, besides the root they last applied.
#[derive(Default)]
pub(super) struct Cursors {
    /// The approval or question the shown-prompt step last acted on (`prompt_moved`).
    prompt: Option<PromptKind>,
    /// The last preparation epoch reported, by owning Session. Each batch has its own epoch, so
    /// an identical batch after a resubmit is reported again and a skipped version loses nothing.
    preparation: HashMap<Uuid, u64>,
}

/// Applies a published root that is not the one last applied, running each named step whose slice
/// moved, in order: new-Session reset, Checklist, agents, prompt queue, settle, restorations,
/// prompt failures, error and pending model, hold release. Returns whether the keyboard is to be
/// given again to whoever has it (a new Session, a settled draft, a panel opened).
pub(super) fn apply(
    previous: Option<&Session>,
    session: &Session,
    agent: &Shared<AgentStore>,
    ui: &Shared<UiStore>,
    composer: &Shared<ComposerStore>,
    cursors: &mut Cursors,
) -> bool {
    let mut refocus = false;
    if new_session(previous, session) {
        reset_for_new_session(agent, ui, cursors);
        refocus = true;
    }
    if checklist_collapses(previous, session) {
        collapse_checklist(ui);
    }
    let moved = agents(previous, session);
    if moved.children {
        agent.borrow_mut().sync_children();
    }
    if moved.delivery {
        agent.borrow_mut().record_delivered_results();
    }
    if prompts(previous, session) {
        agent.borrow_mut().sync_prompts();
    }
    // Settle before restoring: the restored text goes ahead of the draft the settle left.
    let settled = submission(previous, session)
        && settle_submission(session, agent, ui, composer, &mut refocus);
    if restore(previous, session, settled) {
        flush_restorations(agent, composer);
        agent
            .borrow_mut()
            .offer_restorations(session.id(), session.pending_restorations());
        flush_restorations(agent, composer);
    }
    if prompt_failures(previous, session) {
        apply_prompt_failures(agent, ui);
    }
    reconcile_error(previous, session, agent, ui, cursors);
    release_hold(previous, session, ui);
    refocus
}

/// The shown-prompt step: when the approval or question on screen moved, closes the picker and
/// collapses the Checklist as `prompt_moved` says. Returns whether it moved. Gated on its own
/// cursor, because the prompt queue also moves with no publish.
pub(super) fn shown_prompt(
    cursors: &mut Cursors,
    agent: &Shared<AgentStore>,
    ui: &Shared<UiStore>,
) -> bool {
    let now = waiting_prompt_kind(agent);
    let Some(moved) = prompt_moved(cursors.prompt, now) else {
        return false;
    };
    cursors.prompt = now;
    if moved.closes_picker {
        close_picker(ui);
    }
    if moved.collapses_checklist {
        collapse_checklist(ui);
    }
    true
}

/// Puts the restored user turns in the Composer and acknowledges them. The Agent Store holds them
/// while a submission awaits.
// review-decision: restorations that arrive while Composer History is browsing are joined to the shown entry and the stashed draft is dropped — this only happens on Esc during a stream with queued steering turns. Reconsider if restorations can arrive outside that path.
pub(super) fn flush_restorations(agent: &Shared<AgentStore>, composer: &Shared<ComposerStore>) {
    let taken = agent.borrow_mut().take_restorations();
    if !taken.text.is_empty() {
        composer.borrow_mut().restore(&taken.text.join("\n\n"));
    }
    let mut agent = agent.borrow_mut();
    for (session_id, turn_ids) in taken.acknowledgements {
        agent.ack_restoration(session_id, turn_ids);
    }
}

/// The UI writes a summary. It applies until the turn inputs change, so the last writer wins
/// until the Session moves on.
pub(super) fn write_turn(agent: &Shared<AgentStore>, ui: &Shared<UiStore>, summary: TurnSummary) {
    let inputs = agent.borrow().select(TurnInputs::of);
    dispatch_turn(ui, TurnAction::Override(TurnOverride { summary, inputs }));
}

/// The approval or question the Agent waits on.
pub(super) fn waiting_prompt_kind(agent: &Shared<AgentStore>) -> Option<PromptKind> {
    waiting_prompt(prompt_head(agent.borrow().state()).as_ref())
}

/// The question on screen.
pub(super) fn shown_question_id(agent: &Shared<AgentStore>) -> Option<QuestionId> {
    let head = prompt_head(agent.borrow().state())?;
    head.shown_question().map(|(question, _)| question.id)
}

fn dispatch_turn(ui: &Shared<UiStore>, action: TurnAction) {
    ui.borrow_mut().dispatch(UiAction::Turn(action));
}

/// Back to the compact Checklist, at the top.
fn collapse_checklist(ui: &Shared<UiStore>) {
    ui.borrow_mut().dispatch(UiAction::CollapseChecklist);
}

/// Dismisses the picker. The Picker takes the request in on its next event: the Command Picker
/// puts the original draft back then.
fn close_picker(ui: &Shared<UiStore>) {
    ui.borrow_mut().dispatch(UiAction::ClosePicker);
}

/// A new Session starts with no prompt, no children and no failure on show. The stream section
/// is keyed by the id itself and needs no reset; the Question drafts of the Sessions before it
/// are forgotten. An open agents picker drops the children's rows on its next event.
fn reset_for_new_session(agent: &Shared<AgentStore>, ui: &Shared<UiStore>, cursors: &mut Cursors) {
    dispatch_turn(ui, TurnAction::Notice(None));
    agent.borrow_mut().clear_children();
    ui.borrow_mut().dispatch(UiAction::ForgetChildren);
    dispatch_turn(ui, TurnAction::Hold(None));
    agent.borrow_mut().clear_prompts();
    shown_prompt(cursors, agent, ui);
}

/// Shows a failure message and keeps it on show across Session versions until the next submit.
fn show_failure(agent: &Shared<AgentStore>, ui: &Shared<UiStore>, message: String) {
    dispatch_turn(ui, TurnAction::Notice(Some(message.clone())));
    write_turn(agent, ui, TurnSummary::Error(message));
}

/// Settles the submission the UI is waiting on once its outcome is published: consuming
/// `awaiting` is the cursor, so a frame that sees the outcome again does nothing. Returns whether
/// one settled or failed.
fn settle_submission(
    session: &Session,
    agent: &Shared<AgentStore>,
    ui: &Shared<UiStore>,
    composer: &Shared<ComposerStore>,
    refocus: &mut bool,
) -> bool {
    let Some(outcome) = session.live().submission() else {
        return false;
    };
    if !is_awaiting(agent.borrow().state(), outcome.id) {
        return false;
    }
    match &outcome.result {
        Ok(accepted) => finish_accepted(outcome.id, accepted.clone(), agent, ui, composer, refocus),
        Err(error) => {
            agent.borrow_mut().abandon_awaiting();
            show_failure(agent, ui, error.to_string());
            true
        }
    }
}

/// Ends the wait for `id`, records an accepted draft in Composer History and clears it unless the
/// user has edited it since, then carries out a built-in's outcome. Returns whether the
/// submission settled.
fn finish_accepted(
    id: Uuid,
    accepted: AcceptedSubmission,
    agent: &Shared<AgentStore>,
    ui: &Shared<UiStore>,
    composer: &Shared<ComposerStore>,
    refocus: &mut bool,
) -> bool {
    let Some(awaiting) = agent.borrow_mut().settle(id) else {
        return false;
    };
    if let SubmissionSource::Composer { draft } = &awaiting.source
        && composer.borrow_mut().settle(draft)
    {
        *refocus = true;
    }
    // A Question or Approval that arrived while the built-in was in flight owns the keys; a
    // picker or panel opened now would hide it.
    let prompt_active = waiting_prompt_kind(agent).is_some();
    match accepted {
        AcceptedSubmission::UserTurn => {}
        AcceptedSubmission::Builtin(Builtin::OpenPicker(picker)) => {
            if !prompt_active {
                ui.borrow_mut()
                    .dispatch(UiAction::OpenPicker(picker.into()));
            }
        }
        AcceptedSubmission::Builtin(Builtin::OpenConfig(providers)) => {
            if !prompt_active {
                open_config(ui, providers, refocus);
            }
        }
        AcceptedSubmission::Builtin(Builtin::OpenPermissions) => {
            if !prompt_active {
                open_permissions(agent, ui, refocus);
            }
        }
        // The fresh Session's snapshot already reset the status.
        AcceptedSubmission::Builtin(Builtin::NewSession) => {}
        // The Agent answers `/provider` with a picker or a failure, never this.
        AcceptedSubmission::Builtin(Builtin::ChooseProvider) => {}
        AcceptedSubmission::Builtin(Builtin::Exit) => {
            ui.borrow_mut().dispatch(UiAction::Quit(true))
        }
    }
    true
}

fn open_permissions(agent: &Shared<AgentStore>, ui: &Shared<UiStore>, refocus: &mut bool) {
    if ui.borrow().select(permissions_open) || awaiting(agent.borrow().state()).is_some() {
        return;
    }
    close_picker(ui);
    ui.borrow_mut().dispatch(UiAction::OpenPermissions);
    *refocus = true;
}

/// Opens the Config Prompt in the prompt band, or hands an open one the fresh providers.
fn open_config(ui: &Shared<UiStore>, providers: Vec<ProviderEntry>, refocus: &mut bool) {
    let was_open = ui.borrow().select(config_open);
    if !was_open {
        close_picker(ui);
    }
    ui.borrow_mut().dispatch(UiAction::OpenConfig(providers));
    *refocus |= !was_open;
}

/// Offers a prompt again for each decision or reply the Agent did not apply. The handled failure
/// pointers are the cursor.
fn apply_prompt_failures(agent: &Shared<AgentStore>, ui: &Shared<UiStore>) {
    // Which question the user saw before the failures reopened any of them.
    let shown = shown_question_id(agent);
    let fresh = agent.borrow_mut().take_prompt_failures();
    for (key, failure) in fresh {
        match &*failure {
            PromptFailure::Decision(reason) => show_failure(agent, ui, rejection_wording(*reason)),
            PromptFailure::Question(error) => {
                // Tells the user why a question was not answered when it was not the one shown
                // before its failure was applied; the Agent Store already offers it again.
                let id = QuestionId {
                    session_id: key.session_id,
                    tool_item_id: key.tool_item_id,
                };
                if shown != Some(id) {
                    let message = format!("the answer was not applied: {error}");
                    show_failure(agent, ui, message);
                }
            }
        }
    }
}

/// A decision the Agent did not apply leaves its call as it was; the user is told why.
fn rejection_wording(reason: DecisionRejection) -> String {
    match reason {
        DecisionRejection::AlreadyDecided => {
            "that call was already decided and can no longer be changed"
        }
        DecisionRejection::NotWaiting => "that call is no longer waiting for a decision",
        DecisionRejection::RulesRefused => {
            "the rules for this call could not be added: the decision was not applied"
        }
    }
    .to_owned()
}

/// Shows new preparation failures, and drops the pending model when the Agent reports a new
/// error: a rejected model switch leaves the old model in force. The error itself is shown by the
/// derived turn summary; `handled_error` is the cursor.
fn reconcile_error(
    previous: Option<&Session>,
    session: &Session,
    agent: &Shared<AgentStore>,
    ui: &Shared<UiStore>,
    cursors: &mut Cursors,
) {
    let preparation_moved = preparation(previous, session);
    let inputs_moved = turn_inputs(previous, session);
    // A deliberate level-triggered reconcile: it is cheap, and it also settles a switch to the
    // model already in force, which changes no Session slice.
    agent.borrow_mut().reconcile_pending_model();
    let reported = preparation_moved && report_preparation_failures(session, agent, ui, cursors);
    let Some(error) = session.live().error() else {
        return;
    };
    if reported {
        // The Agent's error is shown over a failure reported in the same publish.
        write_turn(agent, ui, TurnSummary::Error(error.to_string()));
    }
    if !(reported || inputs_moved) {
        return;
    }
    let handled = ui.borrow().select(|state| state.turn.handled_error.clone());
    if !handled
        .as_ref()
        .is_some_and(|handled| Arc::ptr_eq(handled, error))
    {
        dispatch_turn(ui, TurnAction::ErrorHandled(Arc::clone(error)));
        agent.borrow_mut().clear_pending_model();
    }
}

/// Shows the preparation failures of the root and of each child that are new. Returns whether any
/// was shown.
fn report_preparation_failures(
    session: &Session,
    agent: &Shared<AgentStore>,
    ui: &Shared<UiStore>,
    cursors: &mut Cursors,
) -> bool {
    let mut reported = false;
    for owner in std::iter::once(session).chain(session.live().children().iter().map(|(_, c)| c)) {
        let live = owner.live();
        let epoch = live.preparation_epoch();
        if live.preparation_failures().is_empty()
            || cursors.preparation.get(&owner.id()) == Some(&epoch)
        {
            continue;
        }
        cursors.preparation.insert(owner.id(), epoch);
        let failures: Vec<_> = live.preparation_failures().iter().cloned().collect();
        show_failure(agent, ui, preparation_wording(&failures));
        reported = true;
    }
    reported
}

fn preparation_wording(failures: &[PreparationFailure]) -> String {
    failures
        .iter()
        .map(|failure| {
            format!(
                "{}: {}",
                failure.token,
                match failure.reason {
                    PreparationFailureReason::UnknownSkill => "unknown skill",
                    PreparationFailureReason::InvalidSkill => "invalid skill package",
                    PreparationFailureReason::SkillInvocationDisabled =>
                        "skill invocation disabled",
                    PreparationFailureReason::SkillLoadFailed => "skill load failed",
                    PreparationFailureReason::InvalidPath => "invalid path",
                    PreparationFailureReason::OutsideWorkspace => "outside workspace",
                    PreparationFailureReason::MissingFile => "file not found",
                    PreparationFailureReason::NotAFile => "not a file",
                    PreparationFailureReason::InvalidUtf8 => "not UTF-8 text",
                    PreparationFailureReason::TooLarge => "file too large",
                    PreparationFailureReason::ReadFailed => "read failed",
                    PreparationFailureReason::CallLimitExceeded => "too many context requests",
                    PreparationFailureReason::AggregateLimitExceeded =>
                        "combined context output too large",
                }
            )
        })
        .collect::<Vec<_>>()
        .join("; ")
}

/// Releases the Interrupted hold once the turn inputs have changed and the cancelled turn has
/// settled or the Session no longer says work is active. The Agent keeps draining the cancelled
/// stream and a delta it publishes derives an active turn, which must not bring the spinner back.
/// Release is permanent: a later open turn at the same ordinal shows the spinner.
fn release_hold(previous: Option<&Session>, session: &Session, ui: &Shared<UiStore>) {
    if !turn_inputs(previous, session) {
        return;
    }
    let Some(ordinal) = ui.borrow().select(|state| state.turn.hold) else {
        return;
    };
    if !(TurnState::holds_interrupted(session, ordinal)
        && SessionTurn::of(session).summary.is_active())
    {
        dispatch_turn(ui, TurnAction::Hold(None));
    }
}

#[cfg(test)]
mod apply_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::protocol::{
        AcceptedSubmission, AgentError, PreparationFailure, PreparationFailureReason,
    };
    use crate::agent::todo::TodoItem;
    use crate::agent::todo::TodoStatus;
    use crate::agent::types::{PromptFailure, PromptKey, UserMessage};

    fn failure() -> Vec<PreparationFailure> {
        vec![PreparationFailure {
            token: "@missing".into(),
            reason: PreparationFailureReason::MissingFile,
        }]
    }

    /// A copy of `session` (same id) that `change` has altered.
    fn moved(session: &Session, change: impl FnOnce(&mut Session)) -> Session {
        let mut next = session.clone();
        change(&mut next);
        next
    }

    fn todo(content: &str) -> TodoItem {
        TodoItem {
            content: content.into(),
            status: TodoStatus::Todo,
        }
    }

    #[test]
    fn a_prompt_appearing_where_none_was_closes_the_picker() {
        for kind in [PromptKind::Approval, PromptKind::Question] {
            assert_eq!(
                prompt_moved(None, Some(kind)).map(|m| m.closes_picker),
                Some(true)
            );
        }
        // One prompt replacing another, or hiding, has no picker to close.
        let replaced = prompt_moved(Some(PromptKind::Question), Some(PromptKind::Approval));
        assert_eq!(replaced.map(|m| m.closes_picker), Some(false));
        assert_eq!(
            prompt_moved(Some(PromptKind::Approval), None).map(|m| m.closes_picker),
            Some(false)
        );
    }

    #[test]
    fn a_question_never_collapses_the_checklist_but_an_approval_after_one_does() {
        let collapses = |previous, now| prompt_moved(previous, now).map(|m| m.collapses_checklist);
        assert_eq!(collapses(None, Some(PromptKind::Question)), Some(false));
        assert_eq!(
            collapses(Some(PromptKind::Approval), Some(PromptKind::Question)),
            Some(false)
        );
        assert_eq!(
            collapses(Some(PromptKind::Question), Some(PromptKind::Approval)),
            Some(true)
        );
        assert_eq!(collapses(None, Some(PromptKind::Approval)), Some(true));
        assert_eq!(collapses(Some(PromptKind::Approval), None), Some(false));
    }

    #[test]
    fn an_unmoved_prompt_does_nothing() {
        assert_eq!(prompt_moved(None, None), None);
        let approval = Some(PromptKind::Approval);
        assert_eq!(prompt_moved(approval, approval), None);
    }

    /// What moves from `previous` to `now`, as `observe_session` decides it.
    fn between(previous: Option<&Session>, now: &Session) -> Moved {
        Moved {
            replaced: new_session(previous, now),
            checklist: checklist_collapses(previous, now),
            agents: agents(previous, now),
            prompts: prompts(previous, now),
            submission: submission(previous, now),
            restorations: restorations(previous, now),
            prompt_failures: prompt_failures(previous, now),
            preparation: preparation(previous, now),
            error_inputs: turn_inputs(previous, now),
            hold_inputs: turn_inputs(previous, now),
        }
    }

    #[derive(Debug)]
    struct Moved {
        replaced: bool,
        checklist: bool,
        agents: AgentsMoved,
        prompts: bool,
        submission: bool,
        restorations: bool,
        prompt_failures: bool,
        preparation: bool,
        error_inputs: bool,
        hold_inputs: bool,
    }

    impl Moved {
        fn nothing(&self) -> bool {
            !self.replaced
                && !self.checklist
                && !self.agents.children
                && !self.agents.delivery
                && !self.prompts
                && !self.submission
                && !self.restorations
                && !self.prompt_failures
                && !self.preparation
                && !self.error_inputs
                && !self.hold_inputs
        }
    }

    #[test]
    fn an_unchanged_session_moves_no_cursor() {
        let session = Session::default();
        assert!(between(Some(&session), &session.clone()).nothing());
    }

    #[test]
    fn a_new_session_id_and_a_first_session_move_every_cursor() {
        let first = Session::default();
        let moved = between(None, &first);
        // A first Session is not a replacement.
        assert!(!moved.replaced);
        let every_slice = |moved: &Moved| {
            moved.agents.children
                && moved.agents.delivery
                && moved.prompts
                && moved.submission
                && moved.restorations
                && moved.prompt_failures
                && moved.preparation
                && moved.error_inputs
                && moved.hold_inputs
        };
        assert!(every_slice(&moved));
        assert!(moved.checklist);

        let replaced = between(Some(&first), &Session::default());
        assert!(replaced.replaced);
        assert!(every_slice(&replaced));
        assert!(replaced.checklist);
    }

    #[test]
    fn the_session_id_compares_by_value() {
        let session = Session::default();
        // A new version of the same Session, however many times, is no replacement.
        let next = moved(&session, |s| s.live_mut().set_mode("plan"));
        assert!(!new_session(Some(&session), &next));
        assert!(!new_session(Some(&next), &session));
    }

    #[test]
    fn an_error_moves_the_turn_inputs_only() {
        let old = Session::default();
        let new = moved(&old, |s| {
            s.live_mut().set_error(AgentError::Other("boom".into()))
        });
        let moved = between(Some(&old), &new);
        assert!(moved.error_inputs);
        assert!(moved.hold_inputs);
        assert!(!moved.prompts);
        assert!(!moved.submission);
        assert!(!moved.preparation);
    }

    #[test]
    fn a_preparation_batch_moves_the_preparation_and_the_turn_inputs() {
        let old = Session::default();
        let new = moved(&old, |s| s.live_mut().set_preparation_failures(failure()));
        let moved = between(Some(&old), &new);
        assert!(moved.preparation);
        assert!(moved.error_inputs);
        assert!(!moved.submission);
    }

    #[test]
    fn a_child_publish_moves_the_children_but_not_the_turn_inputs() {
        let old = Session::default();
        let new = moved(&old, |s| s.live_mut().put_child(Session::default()));
        let moved = between(Some(&old), &new);
        assert!(moved.agents.children);
        assert!(moved.agents.delivery);
        assert!(moved.prompts);
        assert!(moved.preparation);
        assert!(moved.prompt_failures);
        // Child progress must not release a held interruption.
        assert!(!moved.hold_inputs);
        assert!(!moved.error_inputs);
        assert!(!moved.submission);
    }

    #[test]
    fn a_new_turn_moves_the_turns_and_the_turn_inputs() {
        let old = Session::default();
        let new = moved(&old, |s| {
            s.create_pending_user_turn(UserMessage::new("hi")).unwrap();
        });
        let moved = between(Some(&old), &new);
        assert!(moved.agents.delivery);
        assert!(!moved.agents.children);
        assert!(moved.prompts);
        assert!(moved.hold_inputs);
        assert!(!moved.restorations);
    }

    #[test]
    fn a_rejected_turn_moves_the_restorations() {
        let old = Session::default();
        let new = moved(&old, |s| {
            let id = s.create_pending_user_turn(UserMessage::new("hi")).unwrap();
            s.reject_user_turn(id).unwrap();
        });
        let moved = between(Some(&old), &new);
        assert!(moved.restorations);
        assert!(!moved.agents.children);
        assert!(!moved.preparation);
    }

    #[test]
    fn the_restore_step_runs_when_restorations_moved_or_a_submission_settled() {
        let old = Session::default();
        let new = moved(&old, |s| {
            let id = s.create_pending_user_turn(UserMessage::new("hi")).unwrap();
            s.reject_user_turn(id).unwrap();
        });
        assert!(restore(Some(&old), &new, false));
        assert!(restore(Some(&old), &old, true));
        assert!(!restore(Some(&old), &old, false));
    }

    #[test]
    fn a_submission_outcome_moves_the_submission_and_the_turn_inputs() {
        let old = Session::default();
        let new = moved(&old, |s| {
            s.live_mut()
                .set_submission(Uuid::new_v4(), Ok(AcceptedSubmission::UserTurn))
        });
        let moved = between(Some(&old), &new);
        assert!(moved.submission);
        assert!(moved.error_inputs);
        assert!(!moved.agents.delivery);
    }

    #[test]
    fn a_root_prompt_failure_moves_the_prompt_failures_and_the_turn_inputs() {
        let old = Session::default();
        let new = moved(&old, |s| {
            let session_id = s.id();
            s.live_mut().fail_prompt(
                PromptKey {
                    session_id,
                    tool_item_id: Uuid::new_v4(),
                },
                PromptFailure::Question(AgentError::Other("no".into())),
            )
        });
        let moved = between(Some(&old), &new);
        assert!(moved.prompt_failures);
        assert!(moved.error_inputs);
        assert!(!moved.agents.children);
        assert!(!moved.preparation);
    }

    #[test]
    fn a_model_change_moves_no_cursor() {
        let old = Session::default();
        let new = moved(&old, |s| s.set_model("openai/other".parse().unwrap()));
        assert!(between(Some(&old), &new).nothing());
    }

    #[test]
    fn replaced_todos_do_not_collapse_the_checklist_and_neither_do_a_first_session_or_a_model_change()
     {
        let old = Session::default();
        let new = moved(&old, |s| s.todos_mut_for_test().push_back(todo("write")));
        assert!(!checklist_collapses(Some(&old), &new));
        // The same list again, in a new version of the Session: nothing to reset.
        let other = moved(&new, |s| s.set_model("openai/other".parse().unwrap()));
        assert!(!checklist_collapses(Some(&new), &other));
        // A first Session with todos replaces nothing.
        assert!(!checklist_collapses(None, &new));
        // Another Session collapses.
        assert!(checklist_collapses(Some(&other), &Session::default()));
    }

    #[test]
    fn the_todo_list_compares_by_value_not_by_pointer() {
        let old = moved(&Session::default(), |s| {
            s.todos_mut_for_test().push_back(todo("a"));
            s.todos_mut_for_test().push_back(todo("b"));
        });
        // Equal content in a fresh allocation: the same list.
        let rebuilt = moved(&old, |s| {
            let items: Vec<_> = s.todos().iter().cloned().collect();
            *s.todos_mut_for_test() = items.into_iter().collect();
        });
        assert!(!rebuilt.todos().ptr_eq(old.todos()));
        assert!(!checklist_collapses(Some(&old), &rebuilt));
        // Cleared todos collapse; a different list does not.
        let cleared = moved(&rebuilt, |s| s.todos_mut_for_test().clear());
        assert!(checklist_collapses(Some(&rebuilt), &cleared));
        let again = moved(&cleared, |s| s.todos_mut_for_test().push_back(todo("c")));
        assert!(!checklist_collapses(Some(&cleared), &again));
    }
}
