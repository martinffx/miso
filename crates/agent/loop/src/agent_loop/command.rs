//! Command routing and dispatch for a live Agent loop.

use super::work::log_stop;
use super::*;
use miso_core::protocol::McpServerChange;
use miso_core::types::UserTurnStatus;
use std::collections::VecDeque;

/// What a Model change needs to resolve a provider switch: only an idle stage with no active
/// turn can switch.
#[expect(
    clippy::too_many_arguments,
    reason = "the loop's own handles are passed straight through to the switch"
)]
pub(super) fn switch_wait<'a>(
    stage: CallStage,
    commands: &'a mut mpsc::UnboundedReceiver<Command>,
    role: &'a mut LoopRole,
    skills: &'a miso_core::skills::SkillCatalog,
    live: &LiveSession,
    work: &Work,
    call: &ProviderCall,
    held_reloads: &'a mut VecDeque<Box<crate::reload::RootReload>>,
) -> Option<SwitchWait<'a>> {
    (stage == CallStage::Idle && TurnActivity::of(live.session(), work, call) == TurnActivity::Idle)
        .then(|| SwitchWait::new(commands, role.root_subagents_mut(), skills, held_reloads))
}

/// The one command dispatcher, given the `stage` of the Provider Call the command arrives in
/// and the command channel (a Model change serves it while it swaps the provider). `None` means
/// the command channel closed. `route_command` runs before `child_action_allowed`.
pub(super) async fn dispatch_command<P: Provider>(
    role: &mut LoopRole,
    env: &LoopEnv,
    live: &mut LiveSession,
    cmd: Option<Command>,
    state: &mut LoopState<P>,
    stage: CallStage,
    command_rx: &mut mpsc::UnboundedReceiver<Command>,
) -> Result<Next, AgentError> {
    let LoopState {
        work,
        call,
        choice,
        saves,
        auto_approval,
        auto_approval_toggle,
        mcp,
        held_reloads,
        ..
    } = state;
    // Only the daemon can route a verified instruction to another root. Keep the
    // normal request scope so retries share the source Session's decision.
    let mut handoff = None;
    let cmd = match cmd {
        Some(Command::BuildFresh {
            request_id,
            session_id,
            review_id,
            reply,
            destination,
            note,
        }) => {
            if !live.begin_request(request_id, reply) {
                return Ok(Next::Continue);
            }
            handoff = Some(destination);
            Action::PlanDecision {
                session_id,
                review_id,
                decision: miso_core::types::PlanDecision::Approve {
                    context: miso_core::types::BuildContext::Clear,
                    note,
                },
            }
        }
        Some(Command::StartPlan { start, reply }) => {
            let id = uuid::Uuid::new_v4();
            if live.begin_request(id, reply) {
                if let Err(error) = plan::build::start(live, state, env, *start) {
                    live.fail_request(error.to_string());
                    return Ok(Next::Shutdown);
                }
                // Preparing the first turn can arm the next provider call before
                // the log accepts it. A refused destination must never run.
                live.finish_request();
                if matches!(
                    live.settled_reply(id),
                    Some(miso_core::protocol::Reply::Failed { .. })
                ) {
                    return Ok(Next::Shutdown);
                }
            }
            return Ok(Next::Continue);
        }
        Some(command) => {
            match route_command(role.root_subagents_mut(), &env.skills, command, live).await {
                Some(Routed::Action(action)) => action,
                Some(Routed::Shutdown) => {
                    return Ok(match role {
                        // As a root closing unattended does: a turn waiting for the user stays
                        // open, to be asked again.
                        LoopRole::Child(run) if live.session().is_parked() => run.leave_open(),
                        LoopRole::Child(_) | LoopRole::Root(_) => Next::Shutdown,
                    });
                }
                Some(Routed::Message(message)) => {
                    if let LoopRole::Child(run) = role {
                        run.take_message(env, mcp.registry(), live, work, &message)?;
                    }
                    return Ok(Next::Continue);
                }
                None => return Ok(Next::Continue),
            }
        }
        // A Subagent's coordinator is gone without saying how to end, so nothing is settled.
        None => {
            return Ok(match role {
                LoopRole::Child(run) => run.leave_open(),
                LoopRole::Root(_) => Next::Shutdown,
            });
        }
    };
    if !child_action_allowed(live.session(), &cmd) {
        live.record_rejection(Rejection::ChildNotWaiting);
        return Ok(Next::Continue);
    }
    let idle = stage == CallStage::Idle;
    // Replies are only taken while idle: a question is offered, and a paused turn waits, once
    // the response is complete.
    if !idle
        && matches!(
            cmd,
            Action::PlanDecision { .. }
                | Action::QuestionResponse(_)
                | Action::ToolResponse { .. }
                | Action::ToolApproval { .. }
        )
    {
        let reason = match cmd {
            Action::ToolResponse { .. } => "tool responses require a paused assistant turn",
            _ => "that question is not waiting",
        };
        refuse_reply(live, cmd, reason, Rejection::NotIdle);
        return Ok(Next::Continue);
    }
    let leaving_plan = choice.mode().id() == "plan"
        && matches!(
            &cmd,
            Action::SetMode(_) | Action::SetSetting(miso_core::config::Setting::Mode(_))
        );
    let mut dismiss = false;
    match cmd {
        Action::PlanDecision {
            session_id,
            review_id,
            decision,
        } => match plan::review::answer(
            live,
            choice,
            &state.scope.env,
            session_id,
            review_id,
            decision,
        )? {
            plan::review::Response::Stop => dismiss = true,
            plan::review::Response::Resume => work.after_decision(live),
            plan::review::Response::Wait => {}
            plan::review::Response::Fresh(start) => {
                if let Some(destination) = handoff {
                    dismiss = plan::build::handoff(live, destination, start).await;
                } else {
                    live.record_rejection(Rejection::NotWaiting);
                }
            }
        },
        Action::AcknowledgeRestoration {
            session_id,
            turn_ids,
        } => acknowledge_restorations(live, session_id, &turn_ids).await,
        Action::QuestionResponse(response) => {
            if let Some(applied) = answer(live, response) {
                applied.settle(live, work);
            }
        }
        Action::SubmitPiped {
            submission_id,
            text,
            piped,
        } => {
            let prompt = (submission_id, text.as_str(), piped);
            submission::handle_piped_submission(env, mcp.registry(), live, work, prompt).await?;
        }
        Action::SubmitComposer {
            submission_id,
            text,
        } => {
            handle_submission(
                env,
                mcp.registry(),
                choice,
                live,
                work,
                (submission_id, &text),
            )
            .await?;
        }
        Action::SubmitShell { command, .. } => work.submit_shell(mcp.registry(), live, &command),
        Action::ToolResponse {
            tool_item_id,
            response,
        } => {
            if let Err(err) = live.change(|draft| {
                draft.apply_decider(|s| s.complete_tool_item(tool_item_id, *response))
            }) {
                send_error(live, AgentError::from(err));
                live.record_rejection(Rejection::NotWaiting);
            } else {
                work.after_tool_response(live);
            }
        }
        Action::ToolApproval {
            tool_item_id,
            decision,
        } => {
            if let Some(applied) = decide(live, &[tool_item_id], decision, env.rules.as_ref()) {
                applied.settle(live, work);
            }
        }
        Action::ExternalPermission { .. } => live.record_rejection(Rejection::NotWaiting),
        Action::Cancel { .. } => cancel(live, work, call, stage).await?,
        Action::SendQueued => send_queued(live, work, call).await?,
        Action::AddSessionShellRules(added) => {
            apply_session_rule_change(env.rules.as_ref(), live, SessionRuleChange::Add(added));
        }
        Action::RemoveSessionShellRule(rule) => {
            apply_session_rule_change(env.rules.as_ref(), live, SessionRuleChange::Remove(rule));
        }
        Action::RemoveSessionMcpRule(rule) => {
            apply_session_rule_change(env.rules.as_ref(), live, SessionRuleChange::RemoveMcp(rule));
        }
        Action::McpServer {
            name,
            change: McpServerChange::Reconnect,
        } => {
            if let Some(state) = mcp.reconnect(&name) {
                mcp_servers::publish(live, state);
            }
        }
        Action::SetYolo(on) => {
            apply_session_rule_change(env.rules.as_ref(), live, SessionRuleChange::Yolo(on));
        }
        Action::SetModel(model) => {
            let wait = switch_wait(
                stage,
                command_rx,
                role,
                env.skills.as_ref(),
                live,
                work,
                call,
                held_reloads,
            );
            if choice.set_model(model, wait, live).await == Change::Shutdown {
                return Ok(Next::Shutdown);
            }
        }
        Action::SetMode(mode_id) => {
            choice.set_mode(&mode_id, live);
        }
        Action::SetSetting(setting) => {
            let Some(request) = config_saves::request(setting, live) else {
                return Ok(Next::Continue);
            };
            let wait = switch_wait(
                stage,
                command_rx,
                role,
                env.skills.as_ref(),
                live,
                work,
                call,
                held_reloads,
            );
            match choice.apply_setting(request.setting(), wait, live).await {
                Change::Applied => saves.commit(request),
                Change::Unchanged => {}
                Change::Shutdown => return Ok(Next::Shutdown),
            }
        }
        Action::SetAutoApproval(enabled) => {
            let accepted = review_outcomes::set_auto_approval(
                live,
                auto_approval.as_ref(),
                auto_approval_toggle.as_ref(),
                enabled,
            );
            if accepted
                && live.session().live().config().is_some()
                && let Some(request) =
                    config_saves::request(miso_core::config::Setting::AutoApproval(enabled), live)
            {
                saves.commit(request);
            }
        }
    }
    if dismiss || (leaving_plan && choice.mode().id() != "plan") {
        exit_plan(live, work, call, stage).await?;
    }
    Ok(Next::Continue)
}

/// The user's stop of this loop's work, saved before any of it ends.
async fn cancel(
    live: &mut LiveSession,
    work: &mut Work,
    call: &mut ProviderCall,
    stage: CallStage,
) -> Result<(), AgentError> {
    if work.stops_something(live.session(), stage) {
        log_stop(live).await;
    }
    end_work(live, work, call, stage).await
}

/// Leaving Plan Mode or dismissing a plan ends the turn as a Cancel does, but not the Subagents.
/// The stop is saved while the turn ends, so a restart meanwhile does not continue it, and is
/// lifted after, so a later one still continues the Subagents and answers their results.
pub(super) async fn exit_plan(
    live: &mut LiveSession,
    work: &mut Work,
    call: &mut ProviderCall,
    stage: CallStage,
) -> Result<(), AgentError> {
    // An earlier stop is not this one's to lift.
    if live.session().continuation().holds() || !work.stops_something(live.session(), stage) {
        return end_work(live, work, call, stage).await;
    }
    log_stop(live).await;
    let ended = end_work(live, work, call, stage).await;
    live.change(|draft| draft.apply_certain_decider(Session::lift_stop));
    ended
}

/// Ends the work as a Cancel does. Work handles held starts, an opening stream and an idle loop.
async fn end_work(
    live: &mut LiveSession,
    work: &mut Work,
    call: &mut ProviderCall,
    stage: CallStage,
) -> Result<(), AgentError> {
    call.stop();
    let before = live.session().pending_restorations().len();
    work.stop(live, StopPoint::Cancel(stage)).await?;
    record_restored(live, before);
    Ok(())
}

/// Stops the current reply so the queued messages go now. Checked here, not by the Client: a
/// stop with a message still loading or being sent would return its text to the Composer.
async fn send_queued(
    live: &mut LiveSession,
    work: &mut Work,
    call: &mut ProviderCall,
) -> Result<(), AgentError> {
    if !has_message_to_send_now(live.session()) {
        return Ok(());
    }
    call.stop();
    work.stop(live, StopPoint::SendQueued).await
}

/// An Assistant Turn is active, a User Turn is Ready, and none is loading or being sent.
fn has_message_to_send_now(session: &Session) -> bool {
    let mut ready = false;
    for user in session.turns().iter().filter_map(|turn| turn.as_user()) {
        match user.status() {
            UserTurnStatus::Ready => ready = true,
            UserTurnStatus::Pending
            | UserTurnStatus::Materializing
            | UserTurnStatus::Submitting => return false,
            UserTurnStatus::Recorded | UserTurnStatus::Done => {}
        }
    }
    ready && session.has_active_assistant_turn()
}

async fn acknowledge_restorations(
    live: &mut LiveSession,
    session_id: uuid::Uuid,
    turn_ids: &[miso_core::types::TurnId],
) {
    let acknowledged = live.acknowledge_restorations(session_id, turn_ids).await;
    if let Err(err) = acknowledged {
        // The stored copy keeps the restoration for redelivery if the acknowledgment cannot be written.
        let message = format!("restoration acknowledgment failed: {err}");
        send_error(live, AgentError::Other(message.clone()));
        // The request committed no event, so it would otherwise settle as `Accepted`.
        live.fail_request(message);
    }
}
