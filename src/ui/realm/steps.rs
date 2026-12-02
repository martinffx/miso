//! When each named step of `observe_session` runs. A step reads a slice of the Session; it runs
//! when that slice moved between the root the Runtime last observed (`previous`) and the new one,
//! so a publish that moves one slice repeats none of the others. A first root has no previous and
//! moves every slice.
//!
//! A slice is read together with the Session id: a Session with another id moves every slice. The
//! session id and the todo list are reset keys and compare by value (`PartialEq`), never with
//! `Same`, because a false "moved" there visibly loses scroll, selection or the dwell. The other
//! slices compare with `Same`, where a false "moved" only repeats an idempotent step.
//!
//! This module owns `apply`, which runs the steps in order for a new root; `observe` pins the root
//! and calls it. The predicates and the moves they return are private to it.

use crate::agent::protocol::{
    DecisionRejection, Outcome, PreparationFailure, PreparationFailureReason, ProviderEntry,
    QuestionId, Reply, UiPicker,
};
use crate::agent::types::{PromptFailure, Session};
use crate::identity::{Same, same_map, same_vec, same_vec_by};
use crate::ui::realm::types::SubmissionSource;
use crate::ui::store::agent::{
    AGENT_COMMAND_CHANNEL_CLOSED_ERROR, Settled, is_awaiting, prompt_head,
};
use crate::ui::store::screen::{PromptKind, waiting_prompt};
use crate::ui::store::turn::{
    SessionTurn, SessionTurnMemo, TurnAction, TurnInputs, TurnState, TurnSummary, selected_turn,
    write_turn,
};
use crate::ui::store::ui::{UiAction, config_open, permissions_open};
use crate::ui::store::{AgentStore, ComposerStore, Shared, UiStore};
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
struct AgentsMoved {
    /// The children changed: read them (`AgentStore::observe_children`).
    children: bool,
    /// The turns or the children changed: record delivered results.
    delivery: bool,
}

/// What the shown-prompt step does when what the Agent waits on moved. Focus is re-derived either
/// way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PromptMove {
    /// A prompt appeared where none was shown: it replaces the Composer, so a picker has nothing
    /// to offer.
    closes_picker: bool,
    /// An approval replaced a non-approval: the Checklist goes back to its compact view so the
    /// prompt has room. A question leaves it as it is.
    collapses_checklist: bool,
}

/// Shown-prompt step: what to do when the approval or question on screen went from `previous` to
/// `now` (the Config Prompt is not counted), or `None` when it did not move. Unlike the Session
/// steps it is gated on this cursor, because the prompt queue also moves on a decision, a reply
/// or a failure, with no publish.
fn prompt_moved(previous: Option<PromptKind>, now: Option<PromptKind>) -> Option<PromptMove> {
    (previous != now).then_some(PromptMove {
        closes_picker: previous.is_none() && now.is_some(),
        collapses_checklist: now == Some(PromptKind::Approval)
            && previous != Some(PromptKind::Approval),
    })
}

/// New-session step: the Session id was replaced. A first Session is not a replacement.
fn new_session(previous: Option<&Session>, now: &Session) -> bool {
    previous.is_some_and(|previous| previous.id() != now.id())
}

/// Checklist step: whether the Checklist collapses back to compact and the top, for another
/// Session or cleared todos. The Checklist scrolls itself to the top when the todos are replaced.
fn checklist_collapses(previous: Option<&Session>, now: &Session) -> bool {
    match previous {
        None => now.todos().is_empty(),
        Some(previous) if previous.id() != now.id() => true,
        Some(previous) => previous.todos() != now.todos() && now.todos().is_empty(),
    }
}

/// Agents step: launch order and delivery.
fn agents(previous: Option<&Session>, now: &Session) -> AgentsMoved {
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

/// Restorations step: the pending restorations moved.
fn restorations(previous: Option<&Session>, now: &Session) -> bool {
    moved(
        previous,
        now,
        |s| s.pending_restorations().clone(),
        same_vec,
    )
}

/// Restore step: the pending restorations moved, or a submission settled or failed this frame.
/// (The Agent closing runs it too, from the close handler.)
fn restore(previous: Option<&Session>, now: &Session, settled: bool) -> bool {
    settled || restorations(previous, now)
}

/// Prompt failures step: the root's prompt failures or the children moved.
fn prompt_failures(previous: Option<&Session>, now: &Session) -> bool {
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
fn preparation(previous: Option<&Session>, now: &Session) -> bool {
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
/// them. (A settled outcome-bearing reply to the root also releases the hold; `apply` adds that.)
fn turn_inputs(previous: Option<&Session>, now: &Session) -> bool {
    !previous.is_some_and(|previous| TurnInputs::of(previous, 0).holds_for(now, 0))
}

/// One frame's look at the Agent: drains the replies that settled, pins its root and, when that
/// is not the Session `observed` holds, applies it and remembers it. An unchanged Session is
/// ignored, except that a settled reply can still release the Interrupted hold or settle the
/// submission. Returns whether the keyboard is to be given again.
///
/// The drain comes before the pin_root: a reply sent after its publish is never seen before that
/// publish. Pinned first, a frame could pin a Session older than a reply it then drains, and
/// release a hold on a reply whose publish it has not applied.
pub(super) fn observe(
    observed: &mut Option<Session>,
    agent: &Shared<AgentStore>,
    ui: &Shared<UiStore>,
    composer: &Shared<ComposerStore>,
) -> bool {
    let settled = agent.borrow_mut().drain_replies();
    agent.borrow_mut().pin_root();
    // A refused Cancel leaves its turn running, so the hold it set has nothing to wait for.
    if settled.cancel_refused {
        dispatch_turn(ui, TurnAction::Hold(None));
    }
    let Some(session) = agent.borrow().select(Session::clone) else {
        let mut refocus = false;
        settle_submission(settled.submission, agent, ui, composer, &mut refocus);
        return refocus;
    };
    if observed.as_ref().is_some_and(|seen| seen.same(&session)) {
        release_hold(settled.moved, &session, ui);
        let mut refocus = false;
        if settle_submission(settled.submission, agent, ui, composer, &mut refocus) {
            restore_step(&session, agent, composer);
        }
        return refocus;
    }
    let previous = observed.replace(session.clone());
    apply(previous.as_ref(), &session, settled, agent, ui, composer)
}

/// Applies a published root that is not the one last applied, running each named step whose slice
/// moved, in order: new-Session reset, Checklist, agents, prompt queue, settle, restorations,
/// prompt failures, error and pending model, hold release. Returns whether the keyboard is to be
/// given again to whoever has it (a new Session, a settled draft, a panel opened).
fn apply(
    previous: Option<&Session>,
    session: &Session,
    settled: Settled,
    agent: &Shared<AgentStore>,
    ui: &Shared<UiStore>,
    composer: &Shared<ComposerStore>,
) -> bool {
    let mut refocus = false;
    if new_session(previous, session) {
        reset_for_new_session(agent, ui);
        refocus = true;
    }
    if checklist_collapses(previous, session) {
        collapse_checklist(ui);
    }
    let moved = agents(previous, session);
    if moved.children {
        agent.borrow_mut().observe_children();
    }
    if moved.delivery {
        agent.borrow_mut().record_delivered_results();
        agent.borrow_mut().observe_prompts();
    }
    // Settle before restoring: the restored text goes ahead of the draft the settle left.
    let reply_settled = settled.moved;
    let submission_settled =
        settle_submission(settled.submission, agent, ui, composer, &mut refocus);
    if restore(previous, session, submission_settled) {
        restore_step(session, agent, composer);
    }
    if prompt_failures(previous, session) {
        apply_prompt_failures(agent, ui);
    }
    let inputs_moved = turn_inputs(previous, session);
    apply_error(previous, session, inputs_moved, agent, ui);
    release_hold(reply_settled || inputs_moved, session, ui);
    refocus
}

/// Restore step: offers the pending restorations to the Composer.
fn restore_step(session: &Session, agent: &Shared<AgentStore>, composer: &Shared<ComposerStore>) {
    flush_restorations(agent, composer);
    agent
        .borrow_mut()
        .offer_restorations(session.id(), session.pending_restorations());
    flush_restorations(agent, composer);
}

/// The shown-prompt step: when the approval or question on screen moved, closes the picker and
/// collapses the Checklist as `prompt_moved` says. Returns whether it moved. Gated on its own
/// cursor, because the prompt queue also moves with no publish.
pub(super) fn shown_prompt(agent: &Shared<AgentStore>, ui: &Shared<UiStore>) -> bool {
    let now = waiting_prompt_kind(agent);
    let previous = ui.borrow().select(|state| state.turn.shown_prompt);
    let Some(moved) = prompt_moved(previous, now) else {
        return false;
    };
    dispatch_turn(ui, TurnAction::PromptShown(now));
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

/// The Agent is gone: quit if nothing is left to send, else show the channel-closed error.
/// Idempotent, so a later frame that sees the Agent still gone does nothing.
pub(super) fn agent_closed(
    agent: &Shared<AgentStore>,
    ui: &Shared<UiStore>,
    composer: &Shared<ComposerStore>,
    session_turn: &Shared<SessionTurnMemo>,
) {
    if !agent.borrow().is_closed() || !agent.borrow_mut().mark_closed() {
        return;
    }
    agent.borrow_mut().abandon_awaiting();
    agent.borrow_mut().fail_pending_replies();
    flush_restorations(agent, composer);
    // Unlocks the shown question: a reply sent but never answered would stay locked.
    if let Some(id) = shown_question_id(agent) {
        agent
            .borrow_mut()
            .fail_question(id, AGENT_COMMAND_CHANNEL_CLOSED_ERROR);
    }
    let draft = composer.borrow().draft().to_string();
    if (draft.is_empty() || crate::command::registry::is_quit(&draft))
        && waiting_prompt_kind(agent) != Some(PromptKind::Question)
    {
        ui.borrow_mut().dispatch(UiAction::Quit(true));
    } else if !matches!(
        selected_turn(agent, ui, session_turn).summary,
        TurnSummary::Error(_)
    ) {
        write_turn(
            agent,
            ui,
            TurnSummary::Error(AGENT_COMMAND_CHANNEL_CLOSED_ERROR.into()),
        );
    }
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
fn reset_for_new_session(agent: &Shared<AgentStore>, ui: &Shared<UiStore>) {
    dispatch_turn(ui, TurnAction::Notice(None));
    agent.borrow_mut().clear_children();
    ui.borrow_mut().dispatch(UiAction::ForgetChildren);
    dispatch_turn(ui, TurnAction::Hold(None));
    agent.borrow_mut().clear_prompts();
    shown_prompt(agent, ui);
}

/// Shows a failure message and keeps it on show across Session versions until the next submit.
fn show_failure(agent: &Shared<AgentStore>, ui: &Shared<UiStore>, message: String) {
    dispatch_turn(ui, TurnAction::Notice(Some(message.clone())));
    write_turn(agent, ui, TurnSummary::Error(message));
}

/// Settles the submission the UI is waiting on once its reply settles: consuming `awaiting` is
/// the cursor, so a reply to a submission no longer awaited does nothing. Returns whether one
/// settled or failed.
fn settle_submission(
    reply: Option<(Uuid, Reply)>,
    agent: &Shared<AgentStore>,
    ui: &Shared<UiStore>,
    composer: &Shared<ComposerStore>,
    refocus: &mut bool,
) -> bool {
    let Some((id, reply)) = reply else {
        return false;
    };
    if !is_awaiting(agent.borrow().state(), id) {
        return false;
    }
    let message = match reply {
        Reply::Accepted { outcome, .. } => {
            return finish_accepted(id, outcome, agent, ui, composer, refocus);
        }
        Reply::Rejected { reason } => reason.to_string(),
        Reply::Failed { message } => message,
    };
    agent.borrow_mut().abandon_awaiting();
    show_failure(agent, ui, message);
    true
}

/// Ends the wait for `id`, records an accepted draft in Composer History and clears it unless the
/// user has edited it since, then carries out a built-in's outcome. Returns whether the
/// submission settled.
fn finish_accepted(
    id: Uuid,
    outcome: Option<Outcome>,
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
    match outcome {
        // The fresh Session's snapshot already reset the status.
        None | Some(Outcome::UserTurn | Outcome::NewSession | Outcome::Restored { .. }) => {}
        Some(Outcome::Providers(entries)) => {
            if !prompt_active {
                let picker = UiPicker::Providers(entries);
                ui.borrow_mut()
                    .dispatch(UiAction::OpenPicker(picker.into()));
            }
        }
        Some(Outcome::Picker(picker)) => {
            if !prompt_active {
                ui.borrow_mut()
                    .dispatch(UiAction::OpenPicker(picker.into()));
            }
        }
        Some(Outcome::Config(providers)) => {
            if !prompt_active {
                open_config(ui, providers, refocus);
            }
        }
        Some(Outcome::Permissions) => {
            if !prompt_active {
                open_permissions(ui, refocus);
            }
        }
        Some(Outcome::Exit) => ui.borrow_mut().dispatch(UiAction::Quit(true)),
    }
    true
}

fn open_permissions(ui: &Shared<UiStore>, refocus: &mut bool) {
    if ui.borrow().select(permissions_open) {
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
fn apply_error(
    previous: Option<&Session>,
    session: &Session,
    inputs_moved: bool,
    agent: &Shared<AgentStore>,
    ui: &Shared<UiStore>,
) {
    let preparation_moved = preparation(previous, session);
    // A deliberate level-triggered reconcile: it is cheap, and it also settles a switch to the
    // model already in force, which changes no Session slice.
    agent.borrow_mut().settle_pending_model();
    let reported = preparation_moved && report_preparation_failures(session, agent, ui);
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
) -> bool {
    let mut reported = false;
    for owner in std::iter::once(session).chain(session.live().children().iter().map(|(_, c)| c)) {
        let live = owner.live();
        let epoch = live.preparation_epoch();
        let reported_epoch = ui
            .borrow()
            .select(|state| state.turn.preparation.get(&owner.id()).copied());
        if live.preparation_failures().is_empty() || reported_epoch == Some(epoch) {
            continue;
        }
        dispatch_turn(
            ui,
            TurnAction::PreparationReported {
                owner: owner.id(),
                epoch,
            },
        );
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
fn release_hold(inputs_moved: bool, session: &Session, ui: &Shared<UiStore>) {
    if !inputs_moved {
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
mod tests;
