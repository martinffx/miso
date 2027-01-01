//! Sending a submission to the Agent, shared by the Composer and the Picker. Built-ins that only
//! open UI resolve here and send nothing.

use crate::activity::activity_props;
use miso_core::command::registry::{RecognizedSlash, SlashCommandId, recognize};
use miso_core::prompt::PLAN_MODE_ID;
use miso_ui_components::Activity;
use miso_ui_store::agent::remote::SelfUpdateParams;
use miso_ui_store::agent::{SubmissionSource, agent_gone, auto_approval, composer_free, yolo};
use miso_ui_store::composer::DraftKind;
use miso_ui_store::turn::{SessionTurnMemo, TurnAction, TurnSummary, write_notice, write_turn};
use miso_ui_store::ui::{ConfigTab, PickerRequest, UiAction, UsageTab, permissions_open};
use miso_ui_store::{AgentStore, ComposerStore, Shared, UiStore};

/// What a built-in that only opens UI opens.
enum LocalBuiltin {
    Picker(PickerRequest),
    UsageContext(UsageTab),
    Permissions,
    /// The Config Prompt on its MCP tab, without asking the Agent.
    Mcp,
    Trust,
    Auto,
    /// Flips Yolo Mode on the root Session.
    Yolo,
    /// Re-reads config and project inputs for the Client and the Daemon's live roots.
    Reload,
    /// Has the Daemon check for a newer release.
    Update,
    /// Stops the Daemon, so the Client starts one from its own binary.
    Restart,
    /// Stops the Daemon and quits.
    Exit,
    /// Switches the root Session to Plan Mode.
    Plan,
}

/// The task of `/plan <task>`.
fn plan_task(text: &str) -> Option<&str> {
    match recognize(text) {
        RecognizedSlash::Command(resolved) if resolved.command.id == SlashCommandId::Plan => {
            Some(resolved.args).filter(|args| !args.is_empty())
        }
        _ => None,
    }
}

/// Whether `text` is a built-in that changes a Daemon setting rather than being a message the
/// Agent acts on. These are refused while the Daemon is stopped: only a submission wakes it.
fn is_daemon_setting(text: &str) -> bool {
    matches!(
        recognize(text),
        RecognizedSlash::Command(resolved)
            if resolved.args.trim().is_empty()
                && matches!(
                    resolved.command.id,
                    SlashCommandId::Model | SlashCommandId::Config
                )
    )
}

/// The UI a pure-UI built-in opens, or `None` for anything the Agent acts on, including a
/// built-in with arguments, which the Agent refuses.
fn local_builtin(text: &str) -> Option<LocalBuiltin> {
    use LocalBuiltin::{Permissions, Picker, Yolo};
    match recognize(text) {
        RecognizedSlash::Empty => Some(Picker(PickerRequest::Commands)),
        RecognizedSlash::Command(resolved) if resolved.args.trim().is_empty() => {
            match resolved.command.id {
                SlashCommandId::Help => Some(Picker(PickerRequest::Help)),
                SlashCommandId::Theme => Some(Picker(PickerRequest::Themes)),
                SlashCommandId::Mode => Some(Picker(PickerRequest::Modes)),
                SlashCommandId::Agents => Some(Picker(PickerRequest::Agents)),
                SlashCommandId::Usage => Some(LocalBuiltin::UsageContext(UsageTab::Usage)),
                SlashCommandId::Context => Some(LocalBuiltin::UsageContext(UsageTab::Context)),
                SlashCommandId::Permissions => Some(Permissions),
                SlashCommandId::Mcp => Some(LocalBuiltin::Mcp),
                SlashCommandId::Trust => Some(LocalBuiltin::Trust),
                SlashCommandId::Auto => Some(LocalBuiltin::Auto),
                SlashCommandId::Yolo => Some(Yolo),
                SlashCommandId::Reload => Some(LocalBuiltin::Reload),
                SlashCommandId::Update => Some(LocalBuiltin::Update),
                SlashCommandId::Restart => Some(LocalBuiltin::Restart),
                SlashCommandId::Exit => Some(LocalBuiltin::Exit),
                SlashCommandId::Plan => Some(LocalBuiltin::Plan),
                SlashCommandId::Model
                | SlashCommandId::Config
                | SlashCommandId::Clear
                | SlashCommandId::Quit => None,
            }
        }
        _ => None,
    }
}

/// Sends `text` to the Agent unchanged and records the submission as awaiting its answer. The
/// Agent owns what the text means and whether it is acceptable (blank, oversized, blocked
/// Skill). A pure-UI built-in opens its picker or panel at once and submits nothing: the draft
/// settles as an accepted one would. `/plan <task>` switches to Plan Mode and submits the task.
/// A submission already awaiting, or an approval or question on screen, does neither; a new one
/// supersedes an earlier interruption or error and the notice (a pure-UI built-in dismisses an
/// Agent error until a new one arrives); with the Agent gone, `/quit` is the one built-in that
/// needs no Agent. True when it was sent or opened.
pub fn send_submission(
    agent: &Shared<AgentStore>,
    ui: &Shared<UiStore>,
    turn: &Shared<SessionTurnMemo>,
    composer: &Shared<ComposerStore>,
    text: String,
    source: SubmissionSource,
) -> bool {
    if !composer_free(agent.borrow().state()) {
        return false;
    }
    ui.borrow_mut().dispatch(UiAction::DisarmExit);
    if matches!(
        activity_props(agent, ui, turn).activity(),
        Activity::Interrupted | Activity::Error
    ) {
        ui.borrow_mut()
            .dispatch(UiAction::Turn(TurnAction::Hold(None)));
        write_turn(agent, ui, TurnSummary::Idle);
    }
    // A Shell Draft is a command, never a built-in or `/quit`: the text is the Agent's to run.
    if let SubmissionSource::Composer {
        kind: DraftKind::Shell,
        agent: written_for,
        ..
    } = &source
    {
        let sent = agent
            .borrow_mut()
            .submit_shell(text, *written_for)
            .is_some();
        if sent {
            ui.borrow_mut()
                .dispatch(UiAction::Turn(TurnAction::Notice(None)));
            ui.borrow_mut().dispatch(UiAction::MessageSent);
        }
        return sent;
    }
    if let Some(local) = local_builtin(&text) {
        // The error the Agent left on its Session was dismissed with the rest of the display: it
        // is not shown again while the Session carries it.
        let error = agent
            .borrow()
            .select(|session| session.live().error().cloned());
        if let Some(error) = error.flatten() {
            ui.borrow_mut()
                .dispatch(UiAction::Turn(TurnAction::ErrorDismissed(error)));
        }
        ui.borrow_mut()
            .dispatch(UiAction::Turn(TurnAction::Notice(None)));
        if !open_local(agent, ui, local) {
            return false;
        }
        if let SubmissionSource::Composer {
            draft,
            kind,
            agent: written_for,
        } = &source
        {
            composer.borrow_mut().settle(*written_for, draft, *kind);
        }
        return true;
    }
    let task = plan_task(&text);
    // The Agent would act on a built-in instead of reading it: `/clear` would drop the Session.
    if task.is_some_and(|task| {
        matches!(
            recognize(task),
            RecognizedSlash::Empty | RecognizedSlash::Command(_)
        )
    }) {
        show_local_error(agent, ui, "a command cannot be a plan task");
        return false;
    }
    let is_quit = miso_core::command::registry::is_quit(&text);
    // The settings `/model` and `/config` change are the Daemon's: a stopped Daemon takes none of
    // them, and only a submission wakes it. The draft stays, so the command is there to run again.
    if is_daemon_setting(&text) && agent.borrow().is_stopped() {
        agent.borrow_mut().refuse_while_stopped();
        return false;
    }
    // `/quit` needs no Daemon, so it does not wake a stopped one.
    let unreachable = agent_gone(agent.borrow().state()) || agent.borrow().is_stopped();
    let sent = !(unreachable && is_quit) && {
        let mut agent = agent.borrow_mut();
        match task {
            Some(task) => agent.submit_plan_task(task.to_owned(), source),
            None => agent.submit(text.clone(), source),
        }
        .is_some()
    };
    if !sent {
        if is_quit {
            ui.borrow_mut().dispatch(UiAction::Quit(true));
        }
        return false;
    }
    ui.borrow_mut()
        .dispatch(UiAction::Turn(TurnAction::Notice(None)));
    ui.borrow_mut().dispatch(UiAction::MessageSent);
    true
}

/// Shows a failure a local built-in hit before it could send anything.
fn show_local_error(agent: &Shared<AgentStore>, ui: &Shared<UiStore>, message: &str) {
    write_notice(agent, ui, TurnSummary::Error(message.to_owned()));
}

/// Applies what `local` names. `/auto` (`set_auto_approval`), `/yolo` (`set_yolo`), `/plan`
/// (`set_mode`), `/update` (`send_self_update`), `/restart` and `/exit` call the Agent Store; the others only update UI state.
/// False when the draft must be kept: the Mode `/plan` asks for could not be sent, or the action
/// needed a Daemon that the user stopped. A stopped Daemon is never woken here: its refusal shows
/// where the Daemon's errors show, and the draft stays for a retry.
fn open_local(agent: &Shared<AgentStore>, ui: &Shared<UiStore>, local: LocalBuiltin) -> bool {
    // `/exit` quits locally whatever the Daemon is doing, and opens nothing.
    if matches!(local, LocalBuiltin::Exit) {
        // A stopped Daemon has nothing to stop: quitting asks no one, and starts no Daemon.
        if !agent.borrow().is_stopped() {
            let _ = agent.borrow_mut().restart();
        }
        ui.borrow_mut().dispatch(UiAction::Quit(true));
        return true;
    }
    // These send a Command at once: a stopped Daemon takes none of them, and only a submission
    // wakes it. A prompt that only opens (`/trust`, `/mcp`) opens locally; the store refuses the
    // Command its answer sends, and the prompt says so.
    let needs_the_daemon = matches!(
        local,
        LocalBuiltin::Plan
            | LocalBuiltin::Reload
            | LocalBuiltin::Update
            | LocalBuiltin::Restart
            | LocalBuiltin::Yolo
            | LocalBuiltin::Auto
    );
    if needs_the_daemon && agent.borrow().is_stopped() {
        // No optimistic success: the refusal shows and the draft stays.
        agent.borrow_mut().refuse_while_stopped();
        return false;
    }
    match local {
        LocalBuiltin::Plan => return agent.borrow_mut().set_mode(PLAN_MODE_ID.into()),
        LocalBuiltin::Reload => {
            let _ = agent.borrow_mut().reload();
        }
        LocalBuiltin::Update => {
            // The store says why a check could not be sent.
            let _ = agent.borrow_mut().send_self_update(SelfUpdateParams::Check);
        }
        LocalBuiltin::Restart => {
            if agent.borrow_mut().restart() {
                write_notice(agent, ui, TurnSummary::Notice("Restarting daemon…".into()));
            } else {
                show_local_error(agent, ui, "could not ask the daemon to restart");
            }
        }
        LocalBuiltin::Exit => unreachable!("handled above"),
        LocalBuiltin::Yolo => {
            let on = !yolo(&agent.borrow());
            agent.borrow_mut().set_yolo(on);
        }
        LocalBuiltin::Picker(request) => ui.borrow_mut().dispatch(UiAction::OpenPicker(request)),
        LocalBuiltin::UsageContext(tab) => {
            ui.borrow_mut().dispatch(UiAction::ClosePicker);
            ui.borrow_mut().dispatch(UiAction::OpenUsageContext(tab));
        }
        LocalBuiltin::Permissions => {
            if !ui.borrow().select(permissions_open) {
                ui.borrow_mut().dispatch(UiAction::ClosePicker);
                ui.borrow_mut().dispatch(UiAction::OpenPermissions);
            }
        }
        LocalBuiltin::Mcp => {
            // No provider list is fetched, so the Model tab only lacks its signed-in hints. An
            // open prompt keeps the list it has.
            let providers = ui.borrow().select(|state| state.config.clone());
            ui.borrow_mut().dispatch(UiAction::ClosePicker);
            ui.borrow_mut().dispatch(UiAction::OpenConfig(
                providers.unwrap_or_default(),
                Some(ConfigTab::Mcp),
            ));
        }
        LocalBuiltin::Trust => {
            ui.borrow_mut().dispatch(UiAction::ClosePicker);
            ui.borrow_mut().dispatch(UiAction::OpenTrust);
        }
        LocalBuiltin::Auto => {
            let next = !auto_approval(&agent.borrow());
            agent.borrow_mut().set_auto_approval(next);
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use miso_core::protocol::Action;
    use miso_ui_store::agent::{AGENT_COMMAND_CHANNEL_CLOSED_ERROR, awaiting};
    use miso_ui_store::ui::{PickerKind, picker_open, quit};

    /// Drift between the two would make the Agent swallow a command that opened nothing.
    #[test]
    fn the_client_opens_exactly_the_built_ins_the_agent_leaves_to_it() {
        for command in miso_core::command::registry::commands() {
            assert_eq!(
                local_builtin(&format!("/{}", command.name)).is_some(),
                command.id.builtin() == miso_core::protocol::Builtin::ClientOnly,
                "/{}",
                command.name
            );
        }
    }

    struct Stores {
        agent: Shared<AgentStore>,
        ui: Shared<UiStore>,
        turn: Shared<SessionTurnMemo>,
        composer: Shared<ComposerStore>,
        wire: miso_ui_store::agent::remote::fake::FakeConnection,
    }

    impl Stores {
        /// The connection to the Agent drops and cannot be made again.
        fn disconnect(&self) {
            miso_ui_store::test_support::disconnect(&self.wire, &mut self.agent.borrow_mut());
        }

        /// The Daemon said it is stopping because the user asked it to (`miso stop`).
        fn stop(&self) {
            self.wire.arrive(miso_client::Inbound::Message(
                miso_client::ServerMessage::DaemonStopped,
            ));
            self.agent.borrow_mut().drain_inbound();
            self.agent.borrow_mut().pin_root();
            assert!(self.agent.borrow().is_stopped());
        }
    }

    fn stores() -> (Stores, miso_ui_store::test_support::ActionReceiver) {
        let wire = miso_ui_store::agent::remote::fake::FakeConnection::default();
        let stores = Stores {
            agent: Shared::new(miso_ui_store::test_support::detached_over(&wire)),
            ui: Shared::default(),
            turn: Shared::default(),
            composer: Shared::new(ComposerStore::new(std::sync::Arc::default())),
            wire: wire.clone(),
        };
        (
            stores,
            miso_ui_store::test_support::ActionReceiver::over(wire),
        )
    }

    fn send(stores: &Stores, text: &str) -> bool {
        send_submission(
            &stores.agent,
            &stores.ui,
            &stores.turn,
            &stores.composer,
            text.to_string(),
            SubmissionSource::Composer {
                draft: text.into(),
                kind: miso_ui_store::composer::DraftKind::Prompt,
                agent: None,
            },
        )
    }

    #[test]
    fn the_text_is_sent_unchanged_and_awaits_the_answer() {
        let (stores, mut rx) = stores();

        assert!(send(&stores, "/unknown"));

        assert!(matches!(
            rx.try_recv().unwrap(),
            Action::SubmitComposer { text, .. } if text == "/unknown"
        ));
        assert!(awaiting(stores.agent.borrow().state()).is_some());
        assert!(!stores.ui.borrow().select(quit));
    }

    fn send_shell(stores: &Stores, command: &str) -> bool {
        send_submission(
            &stores.agent,
            &stores.ui,
            &stores.turn,
            &stores.composer,
            command.to_string(),
            SubmissionSource::Composer {
                draft: command.into(),
                kind: miso_ui_store::composer::DraftKind::Shell,
                agent: None,
            },
        )
    }

    #[test]
    fn a_shell_draft_is_not_sent_while_a_submission_awaits_or_the_agent_is_gone() {
        let (stores, mut rx) = stores();
        assert!(send_shell(&stores, "ls"));
        rx.try_recv().unwrap();

        assert!(!send_shell(&stores, "pwd"));
        assert!(rx.try_recv().is_err());

        let (gone, _rx) = self::stores();
        gone.disconnect();
        assert!(!send_shell(&gone, "ls"));
        assert!(awaiting(gone.agent.borrow().state()).is_none());
    }

    #[test]
    fn a_closed_channel_sends_nothing_awaits_nothing_and_says_so() {
        let (stores, _rx) = stores();
        stores.disconnect();

        assert!(!send(&stores, "hello"));

        assert!(awaiting(stores.agent.borrow().state()).is_none());
        assert!(!stores.ui.borrow().select(quit));
        let props = activity_props(&stores.agent, &stores.ui, &stores.turn);
        assert_eq!(
            props.text(),
            format!("error: {AGENT_COMMAND_CHANNEL_CLOSED_ERROR}")
        );
    }

    #[test]
    fn quit_quits_locally_when_the_channel_is_closed_or_the_agent_is_gone() {
        let (closed, _rx) = stores();
        closed.disconnect();
        assert!(!send(&closed, "/quit"));
        assert!(closed.ui.borrow().select(quit));

        let (gone, mut rx) = stores();
        gone.disconnect();
        gone.agent.borrow_mut().mark_closed();
        assert!(!send(&gone, "/quit"));
        assert!(gone.ui.borrow().select(quit));
        assert!(rx.try_recv().is_err(), "there is no Agent to ask");

        let (gone, _rx) = stores();
        gone.disconnect();
        gone.agent.borrow_mut().mark_closed();
        assert!(!send(&gone, "hello"));
        assert!(!gone.ui.borrow().select(quit), "only /quit is honoured");
    }

    #[test]
    fn quit_is_the_agents_to_accept_while_it_is_connected() {
        let (stores, mut rx) = stores();

        assert!(send(&stores, "/quit"));

        assert!(matches!(
            rx.try_recv().unwrap(),
            Action::SubmitComposer { .. }
        ));
        assert!(
            !stores.ui.borrow().select(quit),
            "not before the Agent shuts down"
        );
    }

    #[test]
    fn a_pure_ui_built_in_opens_its_picker_at_once_sends_nothing_and_settles_the_draft() {
        for (text, kind) in [
            ("/help", PickerKind::Help),
            ("/theme", PickerKind::Themes),
            ("/mode", PickerKind::Modes),
            ("/agents", PickerKind::Agents),
        ] {
            let (stores, mut rx) = stores();
            stores.composer.borrow_mut().edit(text, text.len());

            assert!(send(&stores, text), "{text}");

            assert!(rx.try_recv().is_err(), "{text}: no request is sent");
            assert_eq!(stores.ui.borrow().select(picker_open), Some(kind), "{text}");
            assert!(awaiting(stores.agent.borrow().state()).is_none(), "{text}");
            assert_eq!(
                stores.composer.borrow().draft().to_string(),
                "",
                "{text}: the draft settled"
            );
        }
    }

    #[test]
    fn trust_opens_the_trust_prompt_closes_any_picker_and_sends_nothing() {
        use miso_ui_store::ui::trust_open;
        let (stores, mut rx) = stores();
        stores
            .ui
            .borrow_mut()
            .dispatch(UiAction::OpenPicker(PickerRequest::Commands));
        stores.composer.borrow_mut().edit("/trust", 6);

        assert!(send(&stores, "/trust"));

        assert!(rx.try_recv().is_err(), "no request is sent");
        assert!(stores.ui.borrow().select(trust_open));
        assert_eq!(stores.ui.borrow().select(picker_open), None);
        assert!(awaiting(stores.agent.borrow().state()).is_none());
        assert_eq!(stores.composer.borrow().draft().to_string(), "");
    }

    #[test]
    fn built_ins_the_agent_acts_on_and_built_ins_with_arguments_are_sent() {
        for text in ["/model", "/config", "/clear", "/quit", "/help me"] {
            let (stores, mut rx) = stores();
            stores.composer.borrow_mut().edit(text, text.len());

            assert!(send(&stores, text), "{text}");

            assert!(
                matches!(
                    rx.try_recv().unwrap(),
                    Action::SubmitComposer { text: sent, .. } if sent == text
                ),
                "{text}"
            );
            assert!(awaiting(stores.agent.borrow().state()).is_some(), "{text}");
            assert_eq!(
                stores.composer.borrow().draft().to_string(),
                text,
                "{text}: not settled"
            );
            assert_eq!(stores.ui.borrow().select(picker_open), None, "{text}");
        }
    }

    #[test]
    fn yolo_flips_yolo_on_the_session_creates_no_turn_and_settles_the_draft() {
        use miso_core::types::{Session, apply_decider};
        for (was_on, expected) in [(false, true), (true, false)] {
            let wire = miso_ui_store::agent::remote::fake::FakeConnection::default();
            let mut session = Session::default();
            if was_on {
                apply_decider(&mut session, |s| s.set_yolo(true)).unwrap();
            }
            let snapshot = miso_client::Snapshot::of(0, session, Vec::new());
            let (stores, _rx) = stores();
            *stores.agent.borrow_mut() = AgentStore::remote(
                Box::new(wire.clone()),
                miso_ui_store::test_support::open_params(),
                snapshot,
            );
            let mut rx = miso_ui_store::test_support::ActionReceiver::over(wire);
            stores.composer.borrow_mut().edit("/yolo", 5);

            assert!(send(&stores, "/yolo"));

            assert!(
                matches!(rx.try_recv().unwrap(), Action::SetYolo(on) if on == expected),
                "was_on={was_on}"
            );
            assert!(rx.try_recv().is_err(), "nothing else is sent");
            assert!(awaiting(stores.agent.borrow().state()).is_none());
            assert_eq!(stores.composer.borrow().draft().to_string(), "");
            assert_eq!(stores.ui.borrow().select(picker_open), None);
        }
    }

    #[test]
    fn yolo_with_arguments_is_sent_to_the_agent_to_refuse() {
        let (stores, mut rx) = stores();

        assert!(send(&stores, "/yolo x"));

        assert!(matches!(
            rx.try_recv().unwrap(),
            Action::SubmitComposer { text, .. } if text == "/yolo x"
        ));
    }

    #[test]
    fn restart_asks_the_daemon_to_shut_down_sends_no_submission_and_settles_the_draft() {
        use miso_client::{ClientCall, OpenParams, OpenStart, Snapshot};
        use miso_ui_store::agent::remote::fake::FakeConnection;
        let wire = FakeConnection::default();
        let snapshot = Snapshot {
            seq: 0,
            session: miso_core::types::Session::default(),
            live: Vec::new(),
            context_breakdown: None,
            subagents: Vec::new(),
            mcp: None,
            project_servers: None,
            sandbox: None,
            provider_pause: None,
        };
        let open = OpenParams {
            start: OpenStart::New,
            cwd: "/work".into(),
            env: Default::default(),
        };
        let (stores, _rx) = stores();
        *stores.agent.borrow_mut() = AgentStore::remote(Box::new(wire.clone()), open, snapshot);
        stores.composer.borrow_mut().edit("/restart", 8);

        assert!(send(&stores, "/restart"));

        let calls: Vec<_> = wire
            .sent()
            .into_iter()
            .map(|message| message.call)
            .collect();
        assert!(
            matches!(calls.as_slice(), [ClientCall::Shutdown(_)]),
            "{calls:?}"
        );
        assert!(awaiting(stores.agent.borrow().state()).is_none());
        assert_eq!(stores.composer.borrow().draft().to_string(), "");
        assert_eq!(stores.ui.borrow().select(picker_open), None);
    }

    #[test]
    fn exit_asks_the_daemon_to_shut_down_sends_no_submission_and_quits() {
        use miso_client::{ClientCall, OpenParams, OpenStart, Snapshot};
        use miso_ui_store::agent::remote::fake::FakeConnection;
        let wire = FakeConnection::default();
        let snapshot = Snapshot {
            seq: 0,
            session: miso_core::types::Session::default(),
            live: Vec::new(),
            context_breakdown: None,
            subagents: Vec::new(),
            mcp: None,
            project_servers: None,
            sandbox: None,
            provider_pause: None,
        };
        let open = OpenParams {
            start: OpenStart::New,
            cwd: "/work".into(),
            env: Default::default(),
        };
        let (stores, _rx) = stores();
        *stores.agent.borrow_mut() = AgentStore::remote(Box::new(wire.clone()), open, snapshot);
        stores.composer.borrow_mut().edit("/exit", 5);

        assert!(send(&stores, "/exit"));

        let calls: Vec<_> = wire
            .sent()
            .into_iter()
            .map(|message| message.call)
            .collect();
        assert!(
            matches!(calls.as_slice(), [ClientCall::Shutdown(_)]),
            "{calls:?}"
        );
        assert!(stores.ui.borrow().select(quit));
        assert_eq!(stores.composer.borrow().draft().to_string(), "");
    }

    #[test]
    fn auto_sends_negated_set_auto_approval_and_settles_the_draft() {
        let mut fixture = miso_ui_store::test_support::LiveFixture::new();
        let mut rx = fixture.receiver();
        let stores = Stores {
            agent: Shared::new(fixture.store()),
            ui: Shared::default(),
            turn: Shared::default(),
            composer: Shared::new(ComposerStore::new(std::sync::Arc::default())),
            wire: fixture.wire.clone(),
        };
        stores.composer.borrow_mut().edit("/auto", 5);

        assert!(send(&stores, "/auto"));
        assert_eq!(rx.try_recv().unwrap(), Action::SetAutoApproval(true));
        assert!(awaiting(stores.agent.borrow().state()).is_none());
        assert_eq!(stores.composer.borrow().draft().to_string(), "");

        fixture.edit(|session| {
            miso_core::types::apply_decider(session, |s| s.set_auto_approval(true)).unwrap();
        });
        stores.agent.borrow_mut().drain_inbound();
        stores.agent.borrow_mut().pin_root();
        stores.composer.borrow_mut().edit("/auto", 5);

        assert!(send(&stores, "/auto"));
        assert_eq!(rx.try_recv().unwrap(), Action::SetAutoApproval(false));
        assert_eq!(stores.composer.borrow().draft().to_string(), "");
    }

    mod plan;
    mod stop;

    #[test]
    fn auto_with_arguments_is_submitted_to_the_agent() {
        let (stores, mut rx) = stores();
        stores.composer.borrow_mut().edit("/auto on", 8);

        assert!(send(&stores, "/auto on"));

        assert!(matches!(
            rx.try_recv().unwrap(),
            Action::SubmitComposer { text, .. } if text == "/auto on"
        ));
        assert!(awaiting(stores.agent.borrow().state()).is_some());
    }

    /// The `/update` checks the store sent.
    fn checks(stores: &Stores) -> usize {
        use miso_client::{ClientCall, SelfUpdateParams};
        let sent = stores.wire.sent().into_iter();
        sent.filter(|message| {
            matches!(
                message.call,
                ClientCall::SelfUpdate(SelfUpdateParams::Check)
            )
        })
        .count()
    }

    #[test]
    fn update_asks_the_daemon_to_check_and_submits_nothing() {
        let (stores, mut rx) = stores();

        assert!(send(&stores, "/update"));

        assert_eq!(checks(&stores), 1);
        assert!(rx.try_recv().is_err());
        assert!(awaiting(stores.agent.borrow().state()).is_none());
    }

    #[test]
    fn update_does_not_wake_a_stopped_daemon() {
        let (stores, _rx) = stores();
        stores.stop();

        assert!(!send(&stores, "/update"));

        assert_eq!(checks(&stores), 0);
        assert!(stores.agent.borrow().is_stopped());
        assert!(stores.wire.woken().is_empty());
    }
}
