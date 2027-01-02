//! When each named step of `observe_session` runs. A step reads a slice of the Session, or the
//! Subagents' copies; it runs when that moved between what the Runtime last observed
//! (`previous`) and the new root,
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

use miso_core::identity::{Same, same_vec, same_vec_by};
use miso_core::protocol::{
    Outcome, PreparationFailure, PreparationFailureReason, ProviderStatus, QuestionId, Reply,
};
use miso_core::types::Excerpt;
use miso_core::types::event::Rejection;
use miso_core::view_state::{EntryKey, Position};
use miso_ui_store::agent::remote::SelfUpdateStatus;
use miso_ui_store::agent::{
    AGENT_COMMAND_CHANNEL_CLOSED_ERROR, PromptFailure, Settled, WaitingKind, is_awaiting,
    prompt_head, waiting_kind,
};
use miso_ui_store::agent::{Copies, SubmissionSource};
use miso_ui_store::turn::{
    SessionTurnMemo, TurnAction, TurnInputs, TurnState, TurnSummary, selected_turn, write_turn,
};
use miso_ui_store::ui::{
    PickerRequest, UiAction, config_open, inspected, transcript_position, trust_awaited,
    update_offered, usage_context,
};
use miso_ui_store::{AgentStore, ComposerStore, Shared, UiStore};
use std::sync::Arc;
use uuid::Uuid;

/// What the Runtime observed last: the root, and the Subagents' copies held with it.
pub(super) type Seen = (Excerpt, Copies);

/// Whether the copies are not those last observed: another Session, no previous root, or a
/// Subagent that changed.
fn copies_moved(previous: Option<&Seen>, now: &Excerpt, copies: &Copies) -> bool {
    !previous.is_some_and(|(root, held)| root.id() == now.id() && held.same(copies))
}

/// Whether `slice` of `now` is not that of `previous`: another Session, or no previous root.
fn moved<T>(
    previous: Option<&Excerpt>,
    now: &Excerpt,
    slice: impl Fn(&Excerpt) -> T,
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
fn prompt_moved(previous: Option<WaitingKind>, now: Option<WaitingKind>) -> Option<PromptMove> {
    (previous != now).then_some(PromptMove {
        closes_picker: previous.is_none() && now.is_some(),
        collapses_checklist: now == Some(WaitingKind::Approval)
            && previous != Some(WaitingKind::Approval),
    })
}

/// New-session step: the Session id was replaced. A first Session is not a replacement.
fn new_session(previous: Option<&Excerpt>, now: &Excerpt) -> bool {
    previous.is_some_and(|previous| previous.id() != now.id())
}

/// Checklist step: whether the Checklist collapses back to compact, for another Session or
/// cleared todos.
fn checklist_collapses(previous: Option<&Excerpt>, now: &Excerpt) -> bool {
    match previous {
        None => now.todos().is_empty(),
        Some(previous) if previous.id() != now.id() => true,
        Some(previous) => previous.todos() != now.todos() && now.todos().is_empty(),
    }
}

/// Project Servers step: the root, or what its `.mcp.json` says, changed. The question closes, and
/// opens again only for an unanswered file, so an answer given by anyone closes it and a new
/// version asks afresh.
fn project_servers_moved(previous: Option<&Excerpt>, now: &Excerpt) -> bool {
    moved(
        previous,
        now,
        |s| s.live().project_servers().cloned(),
        |a, b| a == b,
    )
}

/// Agents step: launch order and delivery.
fn agents(previous: Option<&Excerpt>, now: &Excerpt, children: bool) -> AgentsMoved {
    let turns = moved(
        previous,
        now,
        |s| s.turns().clone(),
        |a, b| same_vec_by(a, b, Arc::ptr_eq),
    );
    AgentsMoved {
        children,
        delivery: children
            || turns
            || moved(
                previous,
                now,
                |s| s.live().external_permissions().clone(),
                Arc::ptr_eq,
            ),
    }
}

/// Restorations step: the pending restorations moved.
fn restorations(previous: Option<&Excerpt>, now: &Excerpt) -> bool {
    moved(
        previous,
        now,
        |s| s.pending_restorations().clone(),
        same_vec,
    )
}

/// Restore step: the pending restorations moved, or a submission settled or failed this frame.
/// (The Agent closing runs it too, from the close handler.)
fn restore(previous: Option<&Excerpt>, now: &Excerpt, settled: bool) -> bool {
    settled || restorations(previous, now)
}

/// Error step, first half: the preparation batch (the root's epoch and failures, or a child)
/// moved.
fn preparation(previous: Option<&Excerpt>, now: &Excerpt, children: bool) -> bool {
    children
        || moved(
            previous,
            now,
            |s| {
                let live = s.live();
                (live.preparation_submission(), live.preparation_failures())
            },
            |(id, failures), (other, others)| id == other && same_vec(failures, others),
        )
}

/// Error and hold release steps: the turn summary's inputs moved. A child's progress is none of
/// them. (A settled outcome-bearing reply to the root also releases the hold; `apply` adds that.)
fn turn_inputs(previous: Option<&Excerpt>, now: &Excerpt) -> bool {
    !previous.is_some_and(|previous| TurnInputs::of(previous).holds_for(now))
}

/// What a frame's look at the Agent leaves for the Runtime to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) struct Observed {
    /// The keyboard is to be given again.
    pub refocus: bool,
    /// The UI moved to another root Session (never on the first one seen).
    pub new_session: bool,
}

/// One frame's look at the Agent: drains the replies that settled, pins its root and, when that
/// or the Subagents' copies are not what `observed` holds, applies them and remembers them. When
/// neither changed they are ignored, except that a settled reply can still release the Interrupted hold or settle the
/// submission.
///
/// The drain comes before the pin_root: a reply sent after its publish is never seen before that
/// publish. Pinned first, a frame could pin a Session older than a reply it then drains, and
/// release a hold on a reply whose publish it has not applied.
pub(super) fn observe(
    observed: &mut Option<Seen>,
    agent: &Shared<AgentStore>,
    ui: &Shared<UiStore>,
    composer: &Shared<ComposerStore>,
) -> Observed {
    let mut settled = agent.borrow_mut().drain_replies();
    if settled.review_accepted {
        dispatch_turn(ui, TurnAction::ReviewAccepted);
    }
    request_subagents(agent, ui);
    if let Some(message) = settled.model_failure.take() {
        agent.borrow_mut().clear_pending_model();
        show_failure(agent, ui, message);
    }
    if let Some(reason) = settled.self_update_failure.take() {
        show_failure(
            agent,
            ui,
            format!("Could not save the update setting: {reason}"),
        );
    }
    agent.borrow_mut().pin_root();
    // A Subagent with no Session yet can start, end or load without the root moving.
    agent.borrow_mut().observe_listing();
    // A refused Cancel leaves its turn running, so the hold it set has nothing to wait for.
    if settled.cancel_refused {
        dispatch_turn(ui, TurnAction::Hold(None));
    }
    let Some(session) = agent.borrow().select(Excerpt::clone) else {
        let mut refocus = false;
        settle_submission(settled.submission, agent, ui, composer, &mut refocus);
        apply_prompt_failures(&settled.prompt_failures, agent, ui);
        apply_auto_approval_failures(&settled.auto_approval_unavailable, agent, ui);
        return Observed {
            refocus,
            ..Observed::default()
        };
    };
    let copies = agent.borrow().copies().clone();
    if observed
        .as_ref()
        .is_some_and(|(root, held)| root.same(&session) && held.same(&copies))
    {
        let mut refocus = false;
        if settle_submission(settled.submission, agent, ui, composer, &mut refocus) {
            restore_step(&session, agent, composer);
        }
        apply_prompt_failures(&settled.prompt_failures, agent, ui);
        apply_auto_approval_failures(&settled.auto_approval_unavailable, agent, ui);
        release_hold(settled.moved, &session, ui);
        return Observed {
            refocus,
            ..Observed::default()
        };
    }
    let previous = observed.replace((session.clone(), copies.clone()));
    let now = (&session, &copies);
    apply(previous.as_ref(), now, settled, agent, ui, composer)
}

/// Subagent step: asks for the Session of the Viewed Agent, if the store does not hold it, and
/// tells the store which turn is at the top of a held view, and forgets the Context tab's choice
/// once that tab is gone.
fn request_subagents(agent: &Shared<AgentStore>, ui: &Shared<UiStore>) {
    let (viewed, choosing, position) = ui.borrow().select(|ui| {
        (
            inspected(ui),
            usage_context(ui).is_some(),
            transcript_position(ui),
        )
    });
    let mut agent = agent.borrow_mut();
    agent.view_from(match position {
        Position::Reading(anchor) => match anchor.entry {
            EntryKey::Turn { turn, .. } | EntryKey::WorkGroup { turn, .. } => Some(turn),
            EntryKey::Banner | EntryKey::Assignment | EntryKey::Error | EntryKey::Gap(_) => None,
        },
        Position::Latest => None,
    });
    agent.view_subagent(viewed);
    if !choosing {
        agent.choose_subagent(None);
    }
}

/// Applies a published root that is not the one last applied, running each named step whose slice
/// moved, in order: new-Session reset, Checklist, agents, prompt queue, settle, restorations,
/// refused prompts, error and pending model, hold release. Returns whether the root is another
/// Session, and whether the keyboard is to be given again to whoever has it (a new Session, a
/// settled draft, a panel opened).
fn apply(
    previous: Option<&Seen>,
    (session, copies): (&Excerpt, &Copies),
    settled: Settled,
    agent: &Shared<AgentStore>,
    ui: &Shared<UiStore>,
    composer: &Shared<ComposerStore>,
) -> Observed {
    let mut refocus = false;
    let children_moved = copies_moved(previous, session, copies);
    let previous = previous.map(|(root, _)| root);
    let new_session = new_session(previous, session);
    if new_session {
        reset_for_new_session(agent, ui, composer);
        refocus = true;
    }
    if checklist_collapses(previous, session) {
        collapse_checklist(ui);
    }
    if project_servers_moved(previous, session) {
        ui.borrow_mut().dispatch(UiAction::CloseProjectServers);
        // An answered file is published too, but only an unanswered one asks.
        if let Some(summary) = session.live().project_servers()
            && summary.answer.is_none()
        {
            ui.borrow_mut().dispatch(UiAction::OpenProjectServers);
        }
    }
    let moved = agents(previous, session, children_moved);
    if moved.children {
        agent.borrow_mut().observe_children();
    }
    if moved.delivery {
        agent.borrow_mut().observe_prompts();
    }
    // Settle before restoring: the restored text goes ahead of the draft the settle left.
    let reply_settled = settled.moved;
    let submission_settled =
        settle_submission(settled.submission, agent, ui, composer, &mut refocus);
    if restore(previous, session, submission_settled) {
        restore_step(session, agent, composer);
    }
    apply_prompt_failures(&settled.prompt_failures, agent, ui);
    apply_auto_approval_failures(&settled.auto_approval_unavailable, agent, ui);
    let inputs_moved = turn_inputs(previous, session);
    let preparation_moved = preparation(previous, session, children_moved);
    apply_error(preparation_moved, session, inputs_moved, agent, ui);
    release_hold(reply_settled || inputs_moved, session, ui);
    Observed {
        refocus,
        new_session,
    }
}

/// Restore step: offers the pending restorations to the Composer.
fn restore_step(session: &Excerpt, agent: &Shared<AgentStore>, composer: &Shared<ComposerStore>) {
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
        // The prompt owns the keys, so a half-pressed sequence has nothing to finish.
        ui.borrow_mut().dispatch(UiAction::ClearPending);
    }
    if moved.collapses_checklist {
        collapse_checklist(ui);
    }
    true
}

/// The Update Prompt step: opens it for the release the store offers, asks about a newer one in
/// its place when the daily check finds that while it is open, and closes it once the Self-Update
/// has moved on, as after another Miso's answer. A stop forgets the status, so the
/// prompt is kept, hidden, until the Daemon says again.
pub(super) fn update_prompt(agent: &Shared<AgentStore>, ui: &Shared<UiStore>) {
    let offer = agent.borrow_mut().take_update_offer();
    if let Some(version) = offer {
        ui.borrow_mut().dispatch(UiAction::OpenUpdate(version));
    }
    let Some(version) = ui.borrow().select(update_offered) else {
        return;
    };
    let status = agent.borrow().self_update().map(|u| u.status.clone());
    match status {
        None => {}
        Some(SelfUpdateStatus::Available { version: now }) if now == version => {}
        Some(SelfUpdateStatus::Available { version: now }) => {
            ui.borrow_mut().dispatch(UiAction::OpenUpdate(now));
        }
        Some(_) => ui.borrow_mut().dispatch(UiAction::CloseUpdate),
    }
}

/// The Trust Prompt step: once the published config shows the answer awaited, closes the prompt
/// and starts the fresh Session, so the new root reads the decision. Gated on its own state, since
/// the save publishes with no other change; idempotent, because closing clears the wait. The
/// `/clear` is an effect, not a submission the user made: a stopped Daemon takes none of it and
/// is never woken for it.
pub(super) fn trust_answered(agent: &Shared<AgentStore>, ui: &Shared<UiStore>) {
    let Some((key, trust)) = ui.borrow().select(trust_awaited) else {
        return;
    };
    let shown = agent
        .borrow()
        .select(|session| {
            session
                .live()
                .config()
                .is_some_and(|config| config.saved.projects.get(&key) == Some(&trust))
        })
        .unwrap_or(false);
    if shown {
        ui.borrow_mut().dispatch(UiAction::CloseTrust);
        // The fresh Session asks about its own file; the old root's question is moot.
        ui.borrow_mut().dispatch(UiAction::CloseProjectServers);
        agent
            .borrow_mut()
            .submit_effect("/clear".to_owned(), SubmissionSource::Picker);
    }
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
    let nothing_to_send = composer
        .borrow()
        .unsent()
        .all(miso_core::command::registry::is_quit);
    if nothing_to_send
        && !matches!(
            waiting_prompt_kind(agent),
            Some(WaitingKind::Question | WaitingKind::PlanReview)
        )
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
pub(super) fn waiting_prompt_kind(agent: &Shared<AgentStore>) -> Option<WaitingKind> {
    waiting_kind(agent.borrow().state())
}

/// The question on screen.
pub(super) fn shown_question_id(agent: &Shared<AgentStore>) -> Option<QuestionId> {
    let head = prompt_head(agent.borrow().state())?;
    head.shown_question().map(|(question, _)| question.id)
}

fn dispatch_turn(ui: &Shared<UiStore>, action: TurnAction) {
    ui.borrow_mut().dispatch(UiAction::Turn(action));
}

/// Back to the compact Checklist.
fn collapse_checklist(ui: &Shared<UiStore>) {
    ui.borrow_mut().dispatch(UiAction::CollapseChecklist);
}

/// Dismisses the picker. The Picker takes the request in on its next event: the Command Picker
/// puts the original draft back then.
fn close_picker(ui: &Shared<UiStore>) {
    ui.borrow_mut().dispatch(UiAction::ClosePicker);
}

/// A new Session starts with no prompt, no children, no failure on show and no work seen, so
/// leaving a Session mid-turn does not read as that work ending. The Transcript is keyed by the
/// Session id itself and needs no reset; the Question drafts of the Sessions before it are
/// forgotten. An open agents picker drops the children's rows on its next event.
fn reset_for_new_session(
    agent: &Shared<AgentStore>,
    ui: &Shared<UiStore>,
    composer: &Shared<ComposerStore>,
) {
    dispatch_turn(ui, TurnAction::Notice(None));
    dispatch_turn(
        ui,
        TurnAction::Seen {
            shown: TurnSummary::Idle,
            own: TurnSummary::Idle,
        },
    );
    agent.borrow_mut().clear_children();
    composer.borrow_mut().forget_children();
    ui.borrow_mut().dispatch(UiAction::ForgetChildren);
    dispatch_turn(ui, TurnAction::Hold(None));
    agent.borrow_mut().clear_prompts();
    shown_prompt(agent, ui);
}

/// Shows a failure message and keeps it on show across Session versions until the next submit.
fn show_failure(agent: &Shared<AgentStore>, ui: &Shared<UiStore>, message: String) {
    dispatch_turn(
        ui,
        TurnAction::Notice(Some(TurnSummary::Error(message.clone()))),
    );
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
    match reply {
        Reply::Accepted { outcome, .. } => {
            finish_accepted(id, outcome, agent, ui, composer, refocus)
        }
        // The Agent took the submission but could not save it: it settles like an acceptance, and
        // the message says why.
        Reply::Failed { message } => {
            let settled = finish_accepted(id, None, agent, ui, composer, refocus);
            show_failure(agent, ui, message);
            settled
        }
        Reply::Rejected { reason } => {
            agent.borrow_mut().abandon_awaiting();
            show_failure(agent, ui, reason.to_string());
            true
        }
    }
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
    if let SubmissionSource::Composer {
        draft,
        kind,
        agent: written_for,
    } = &awaiting.source
        && composer.borrow_mut().settle(*written_for, draft, *kind)
    {
        *refocus = true;
    }
    // A Question or Approval that arrived while the built-in was in flight owns the keys; a
    // picker or panel opened now would hide it.
    let prompt_active = waiting_prompt_kind(agent).is_some();
    match outcome {
        // The fresh Session's snapshot already reset the status.
        None | Some(Outcome::UserTurn | Outcome::NewSession { .. } | Outcome::Restored { .. }) => {}
        Some(Outcome::Providers(entries)) => {
            if !prompt_active {
                ui.borrow_mut()
                    .dispatch(UiAction::OpenPicker(PickerRequest::Models(Arc::new(
                        entries,
                    ))));
            }
        }
        Some(Outcome::Config(providers)) => {
            if !prompt_active {
                open_config(ui, providers, refocus);
            }
        }
        Some(Outcome::Exit) => ui.borrow_mut().dispatch(UiAction::Quit(true)),
    }
    true
}

/// Opens the Config Prompt in the prompt band, or hands an open one the fresh providers.
fn open_config(ui: &Shared<UiStore>, providers: Vec<ProviderStatus>, refocus: &mut bool) {
    let was_open = ui.borrow().select(config_open);
    if !was_open {
        close_picker(ui);
    }
    ui.borrow_mut()
        .dispatch(UiAction::OpenConfig(providers, None));
    *refocus |= !was_open;
}

fn apply_auto_approval_failures(
    reasons: &[String],
    agent: &Shared<AgentStore>,
    ui: &Shared<UiStore>,
) {
    for reason in reasons {
        show_failure(agent, ui, reason.clone());
    }
}

/// Offers a prompt again for each decision or answer the Agent refused in a `Rejected` reply, and
/// tells the user why.
fn apply_prompt_failures(
    failures: &[PromptFailure],
    agent: &Shared<AgentStore>,
    ui: &Shared<UiStore>,
) {
    if failures.is_empty() {
        return;
    }
    // Which question the user saw before the failures reopened any of them.
    let shown = shown_question_id(agent);
    agent.borrow_mut().reopen_prompts(failures);
    for failure in failures {
        match failure {
            PromptFailure::PlanReview {
                request, reason, ..
            } => {
                let failed = TurnAction::ReviewFailed {
                    request: *request,
                    reason: reason.clone(),
                };
                dispatch_turn(ui, failed);
                write_turn(agent, ui, TurnSummary::Error(reason.clone()));
            }
            PromptFailure::Decision { reason, .. } => {
                show_failure(agent, ui, rejection_wording(reason));
            }
            PromptFailure::Answer { id, reason } => {
                // Tells the user why a question was not answered when it was not the one shown
                // before its failure was applied; the Agent Store already offers it again.
                if shown != Some(*id) {
                    let message = format!("the answer was not applied: {reason}");
                    show_failure(agent, ui, message);
                }
            }
        }
    }
}

/// A decision the Agent did not apply leaves its call as it was; the user is told why.
fn rejection_wording(reason: &Rejection) -> String {
    match reason {
        Rejection::AlreadyDecided => "that call was already decided and can no longer be changed",
        Rejection::RulesRefused => {
            "the rules for this call could not be added: the decision was not applied"
        }
        _ => "that call is no longer waiting for a decision",
    }
    .to_owned()
}

/// Shows new preparation failures, and drops the pending model when the Agent reports a new
/// error: a rejected model switch leaves the old model in force. The error itself is shown by the
/// derived turn summary; `handled_error` is the cursor.
fn apply_error(
    preparation_moved: bool,
    session: &Excerpt,
    inputs_moved: bool,
    agent: &Shared<AgentStore>,
    ui: &Shared<UiStore>,
) {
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
    session: &Excerpt,
    agent: &Shared<AgentStore>,
    ui: &Shared<UiStore>,
) -> bool {
    let mut reported = false;
    let copies = agent.borrow().copies().clone();
    for owner in std::iter::once(session).chain(copies.iter()) {
        let live = owner.live();
        let Some(submission_id) = live.preparation_submission() else {
            continue;
        };
        let known = ui
            .borrow()
            .select(|state| state.turn.preparation.get(&owner.id()).copied());
        if live.preparation_failures().is_empty() || known == Some(submission_id) {
            continue;
        }
        dispatch_turn(
            ui,
            TurnAction::PreparationReported {
                owner: owner.id(),
                submission_id,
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
/// Release is permanent: a later open turn shows the spinner.
fn release_hold(inputs_moved: bool, session: &Excerpt, ui: &Shared<UiStore>) {
    if !inputs_moved {
        return;
    }
    let Some(held) = ui.borrow().select(|state| state.turn.hold) else {
        return;
    };
    if !(TurnState::holds_interrupted(session, held) && session.session_turn().summary.is_active())
    {
        dispatch_turn(ui, TurnAction::Hold(None));
    }
}

#[cfg(test)]
mod apply_tests;

#[cfg(test)]
mod auto_approval_tests;

#[cfg(test)]
mod hold_tests;

#[cfg(test)]
mod tests;
