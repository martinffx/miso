//! One run: the prompt is sent, followed until it settles, and its answer printed.

use std::collections::HashSet;
use std::fmt::Display;
use std::io::{self, Write};
use std::sync::mpsc::RecvTimeoutError;
use std::time::Instant;

use miso_client::{
    Answer, Answered, Assembling, Assembly, AttachParams, ClientCall, ClientMessage, Follow, Gap,
    Inbound, REASON_GRACE, Receiving, Replicas, RequestParams, RpcError, Seated, Sending,
    ServerMessage, ServerResult, Snapshot, TurnsReply, Update,
};
use miso_core::protocol::{Action, Reply, RequestId, SubmissionId};
use miso_core::session_log::Seq;
use miso_core::text::sanitize_terminal_text;
use miso_core::types::{ItemId, PipedText, Session};

use crate::activity::{Printed, activity, leftover};
use crate::answer::answer;
use crate::decisions::decisions;
use crate::inbox::{Inbox, Input};
use crate::output::{Output, print_answer};
use crate::ownership::{Ownership, SessionId, Standing};

mod reconnect;
mod stop;

pub use reconnect::Reach;
use stop::Cancel;

const LOST: &str = "lost the connection to the daemon";
const DAEMON_STOPPED: &str = "the daemon was stopped";
const NO_ANSWER: &str = "the model gave no answer";
const MISSING: &str =
    "the prompt is no longer in the session; another client may have taken it back";
const STOPPED: &str = "interrupted";
const MAY_STILL_RUN: &str = "the prompt may still run there, so do not send it again";
const PIPED_UNSUPPORTED: &str =
    "the running daemon is too old to take piped text; run /restart in miso to update it";

/// How a run ended, which the binary turns into its exit code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ended {
    Finished,
    /// The reason is on stderr.
    Failed,
    /// The user pressed Ctrl-C.
    Interrupted,
}

/// Sends `text`, which is not a built-in, and `piped` to the Session of `seated`, and blocks until
/// all the work they started has settled, or `inbox` was told of a Ctrl-C and the work has stopped.
/// Only the answer goes to stdout.
pub fn run(
    seated: Seated,
    text: &str,
    piped: Option<PipedText>,
    reach: Option<Reach>,
    inbox: &Inbox,
    output: Output<impl Write, impl Write>,
) -> Ended {
    let Output {
        stdout,
        stdout_is_terminal,
        stderr,
    } = output;
    let (sending, receiving) = seated.client.split();
    // A run refuses a Session with a running Subagent, so none is asked for yet.
    let replicas = Replicas::new(*seated.snapshot);
    let mut run = Run {
        printed: Printed::before_prompt(&replicas),
        ownership: Ownership::before_prompt(&replicas),
        submission: Submission::NotSent,
        interrupted: false,
        cancel: None,
        recovery: Recovery::Following,
        decided: HashSet::new(),
        follow: Follow::new(replicas),
        sending,
        reach,
        piped: piped.is_some(),
        stderr,
    };
    let answer = run.answer(inbox, receiving, text, piped);
    // One that came with the last updates is seen here, before anything is printed.
    run.interrupted |= inbox.interrupted();
    if run.interrupted {
        run.say(STOPPED);
        if run.may_still_run() {
            run.say(format_args!("{MAY_STILL_RUN}\n{}", run.resume_command()));
        }
        return Ended::Interrupted;
    }
    match answer.and_then(|answer| print_answer(stdout, stdout_is_terminal, &answer)) {
        Ok(()) => {
            run.say(run.resume_command());
            Ended::Finished
        }
        Err(reason) => {
            run.say(format_args!("Error: {}", sanitize_terminal_text(&reason)));
            Ended::Failed
        }
    }
}

/// Whether the root is followed. While it is not, nothing is judged by it.
enum Recovery {
    Following,
    /// The call for a fresh Snapshot. What the Daemon sends before it is older, and dropped.
    Attaching(RequestId),
    /// The Snapshot came, and the root's turns are on the way.
    Assembling(Box<Assembly>),
}

/// What the Daemon said to the prompt. A refusal ends the prompt in `Follow`.
enum Submission {
    NotSent,
    Unanswered(RequestId),
    /// Accepted, with the last line it committed.
    Accepted(Seq),
}

struct Run<E> {
    follow: Follow,
    printed: Printed,
    ownership: Ownership,
    submission: Submission,
    interrupted: bool,
    cancel: Option<Cancel>,
    recovery: Recovery,
    /// The waiting calls and questions already denied or declined.
    decided: HashSet<ItemId>,
    /// Dropping it closes the connection, which ends the thread that reads.
    sending: Sending,
    reach: Option<Reach>,
    /// Whether the prompt has piped text, which an older Daemon refuses.
    piped: bool,
    stderr: E,
}

impl<E: Write> Run<E> {
    /// Sends the prompt and follows it to its answer, or to the reason there is none.
    fn answer(
        &mut self,
        inbox: &Inbox,
        receiving: Receiving,
        text: &str,
        piped: Option<PipedText>,
    ) -> Result<String, String> {
        if inbox.interrupted() {
            self.interrupted = true;
            return Err(STOPPED.into());
        }
        if self.follow.is_busy() {
            return Err(miso_client::busy_session(self.root().id()));
        }
        inbox
            .read(receiving)
            .map_err(|error| format!("could not read from the daemon: {error}"))?;
        self.submit(text, piped)?;
        let ended = self.settled(inbox)?;
        match (ended, self.ownership.standing()) {
            (Answer::Failed(reason), Standing::TakenOver { .. }) => {
                return Err(format!("{reason}\n{}", self.resume_command()));
            }
            (Answer::Failed(reason), _) => return Err(reason),
            (Answer::Cancelled, _) => return Err("the prompt was cancelled".into()),
            (Answer::Finished, Standing::TakenOver { prompt_taken_up }) => {
                return Err(self.taken_over(prompt_taken_up));
            }
            (Answer::Finished, _) => {}
        }
        if self.interrupted {
            return Err(STOPPED.into());
        }
        let answer = answer(self.root()).ok_or(NO_ANSWER)?;
        for line in leftover(self.follow.replicas(), &mut self.printed) {
            self.say(line);
        }
        Ok(answer)
    }

    fn submit(&mut self, text: &str, piped: Option<PipedText>) -> Result<(), String> {
        let id = RequestId::new_v4();
        self.submission = Submission::Unanswered(id);
        self.follow.begin(id, text);
        let submission_id = SubmissionId::new_v4();
        let text = text.to_owned();
        let action = match piped {
            Some(piped) => Action::SubmitPiped {
                submission_id,
                text,
                piped,
            },
            None => Action::SubmitComposer {
                submission_id,
                text,
            },
        };
        self.send(id, action)
            .map_err(|error| format!("could not send the prompt: {error}"))
    }

    /// Takes what the Daemon sends until the prompt has ended.
    fn settled(&mut self, inbox: &Inbox) -> Result<Answer, String> {
        // When a prompt that waits for a reason gives up: messages that change nothing do not
        // push it back.
        let mut deadline: Option<Instant> = None;
        loop {
            let whole = matches!(self.recovery, Recovery::Following);
            if whole {
                if let Submission::Accepted(last) = self.submission
                    && self.follow.replicas().seq() >= last
                    && self.follow.ours().is_empty()
                {
                    self.follow.prompts().unreached(MISSING);
                }
                let older = self.ownership.older_subagents();
                let ended = self
                    .follow
                    .settle(|replicas| replicas.subagents_unfinished_besides(older))
                    .pop();
                if let Some((_, answer)) = ended {
                    return Ok(answer);
                }
                self.follow_cancel()?;
            }
            if let Standing::TakenOver { prompt_taken_up } = self.ownership.standing()
                && matches!(self.submission, Submission::Accepted(_))
                && !self.cancelling()
            {
                return Err(self.taken_over(prompt_taken_up));
            }
            let input = if whole && self.follow.prompts().awaiting_reason() {
                let at = *deadline.get_or_insert_with(|| Instant::now() + REASON_GRACE);
                match inbox
                    .inputs
                    .recv_timeout(at.saturating_duration_since(Instant::now()))
                {
                    Ok(input) => input,
                    Err(RecvTimeoutError::Timeout) => {
                        deadline = None;
                        self.follow.prompts().quiet();
                        continue;
                    }
                    Err(RecvTimeoutError::Disconnected) => return Err(LOST.into()),
                }
            } else {
                deadline = None;
                inbox.inputs.recv().map_err(|_| LOST)?
            };
            match input {
                Input::Daemon(inbound) => match *inbound {
                    Inbound::Disconnected(error) if self.reach.is_some() => {
                        tracing::warn!(?error, "lost the daemon; connecting again");
                        self.reconnect(inbox)?;
                        deadline = None;
                    }
                    inbound => self.receive(inbound)?,
                },
                Input::Interrupt => self.interrupt()?,
                // Only a wait for the Daemon asks for one, and it takes it.
                Input::Reopened(_) => {}
            }
        }
    }

    fn receive(&mut self, inbound: Inbound) -> Result<(), String> {
        match inbound {
            Inbound::Message(ServerMessage::SessionUpdate { session_id, update }) => {
                match &mut self.recovery {
                    Recovery::Following => self.update(session_id, update)?,
                    Recovery::Attaching(_) => {}
                    Recovery::Assembling(assembly) => {
                        if let Err(gap) = assembly.apply(session_id, update) {
                            self.gap(gap)?;
                        }
                    }
                }
            }
            Inbound::Message(ServerMessage::Result { id, result }) if matches!(self.recovery, Recovery::Attaching(asked) if asked == id) =>
            {
                let ServerResult::Snapshot(snapshot) = result else {
                    return Err("the daemon answered attach with something else".into());
                };
                let (assembly, call) = Assembly::new(snapshot);
                self.recovery = Recovery::Assembling(Box::new(assembly));
                self.send_message(&call)?;
            }
            Inbound::Message(ServerMessage::Result {
                id,
                result: ServerResult::Turns(reply),
            }) => self.turns(id, *reply)?,
            Inbound::Message(ServerMessage::Result {
                id,
                result: ServerResult::Reply(reply),
            }) => {
                if let Reply::Accepted { seqs, .. } = &reply
                    && matches!(self.submission, Submission::Unanswered(sent) if sent == id)
                {
                    self.submission = Submission::Accepted(*seqs.end());
                }
                if let Some(cancel) = self.cancel.as_mut() {
                    cancel.replied(id, &reply);
                }
                self.follow.prompts().replied(id, &reply);
            }
            Inbound::Message(ServerMessage::Error {
                id: Some(id),
                error,
            }) => {
                self.refused(id, &error)?;
            }
            // The user stopped it (`miso stop`): connecting again would start it, and the work it
            // stopped, without being asked. This run has no next prompt to wake it with.
            Inbound::Message(ServerMessage::DaemonStopped) => return Err(self.daemon_stopped()),
            // A run leaves updates to the Daemon and the Clients that stay.
            Inbound::Message(ServerMessage::SelfUpdateStatus(_)) => {}
            Inbound::Message(message) => tracing::warn!(?message, "an answer nobody waits for"),
            Inbound::Malformed(fault) => {
                tracing::warn!(%fault, "the daemon sent a line that is not a message");
                if let Some(id) = fault.id {
                    self.refused(id, &fault.error)?;
                }
            }
            Inbound::Disconnected(error) => {
                tracing::warn!(?error, "lost the daemon");
                return Err(LOST.into());
            }
        }
        Ok(())
    }

    /// An update of the feed of Session `session_id`, for a root that is followed.
    fn update(&mut self, session_id: SessionId, update: Update) -> Result<(), String> {
        match self.follow.apply(session_id, update) {
            Ok(true) => self.changed(),
            Ok(false) => Ok(()),
            Err(gap) => self.gap(gap),
        }
    }

    /// A Session cannot be followed: the root is put together again.
    fn gap(&mut self, gap: Gap) -> Result<(), String> {
        match gap {
            Gap::Closed => Err(gap.to_string()),
            Gap::Lagged | Gap::Fold(_) => {
                tracing::warn!(%gap, "asking the daemon for a snapshot");
                self.attach()
            }
        }
    }

    /// The Daemon answered `turns` call `id`, about the root that is being put together or about
    /// a Subagent.
    fn turns(&mut self, id: RequestId, reply: TurnsReply) -> Result<(), String> {
        match &mut self.recovery {
            Recovery::Assembling(assembly) => match assembly.answered(id, reply) {
                Some(Assembling::Ask(call)) => self.send_message(&call),
                Some(Assembling::Done { snapshot, later }) => {
                    self.recovery = Recovery::Following;
                    self.attached(*snapshot)?;
                    for (session_id, update) in later {
                        self.update(session_id, update)?;
                    }
                    Ok(())
                }
                None => Ok(()),
            },
            // One that answers before a Snapshot does is older than it.
            Recovery::Attaching(_) => Ok(()),
            Recovery::Following => match self.follow.replicas_mut().answered(id, reply) {
                Answered::Not => Ok(()),
                Answered::Ask(call) => self.send_message(&call),
                Answered::Loaded(_) => self.changed(),
            },
        }
    }

    /// The root is whole again: its Snapshot replaces the Sessions, and each running Subagent it
    /// lists is asked for.
    fn attached(&mut self, snapshot: Snapshot) -> Result<(), String> {
        if self.follow.resnapshot(snapshot) {
            self.ownership.ambiguous_prompt();
        }
        self.load_running()?;
        self.changed()
    }

    /// Asks for each running Subagent the latest Snapshot listed.
    fn load_running(&mut self) -> Result<(), String> {
        for (_, call) in self.follow.replicas_mut().ask_running() {
            self.send_message(&call)?;
        }
        Ok(())
    }

    /// The Daemon could not take call `id`, which the run cannot go on without when it is an
    /// attach, a call for the root's turns or a Cancel.
    fn refused(&mut self, id: RequestId, error: &RpcError) -> Result<(), String> {
        let reason = match error {
            RpcError::InvalidParams(_) if self.piped => PIPED_UNSUPPORTED.to_owned(),
            error => error.to_string(),
        };
        let cancel = self.cancel.as_ref().map(Cancel::id);
        if matches!(self.recovery, Recovery::Attaching(asked) if asked == id) || cancel == Some(id)
        {
            return Err(reason);
        }
        if let Recovery::Assembling(assembly) = &mut self.recovery
            && assembly.asked() == id
        {
            return match assembly.refused(error) {
                Some(call) => self.send_message(&call),
                None => Err(reason),
            };
        }
        if matches!(self.recovery, Recovery::Following)
            && let Some((subagent_id, again)) = self.follow.replicas_mut().refused(id, error)
        {
            if let Some(call) = again {
                return self.send_message(&call);
            }
            // With no copy of it, what waits on the user in a running one is never seen. A Cancel
            // on its way stops it.
            if self.follow.replicas().unfinished().contains(&subagent_id)
                && !self.ownership.older_subagents().contains(&subagent_id)
                && !self.interrupted
            {
                return Err(format!(
                    "could not load a running Subagent: {reason}\n\
                     the prompt is still running; resume it with\n{}",
                    self.resume_command()
                ));
            }
            tracing::warn!(%subagent_id, reason, "leaving out a Subagent that did not load");
            return Ok(());
        }
        self.follow.prompts().refused(id, reason);
        Ok(())
    }

    /// Asks for a fresh Snapshot, on the same connection.
    fn attach(&mut self) -> Result<(), String> {
        let id = RequestId::new_v4();
        self.recovery = Recovery::Attaching(id);
        let call = ClientCall::Attach(AttachParams {
            plan_reviews: false,
            session_id: self.root().id(),
        });
        self.send_message(&ClientMessage { id, call })
    }

    fn send_message(&self, message: &ClientMessage) -> Result<(), String> {
        let sent = self.sending.send(message);
        self.unless_reachable(sent).map_err(|_| LOST.into())
    }

    /// The Sessions changed: says what is new, acknowledges the Pending Restorations that hold only
    /// this run's input, which no TUI would show, and decides what waits for a person. Whose work
    /// it is comes first, so that someone else's is left alone.
    fn changed(&mut self) -> Result<(), String> {
        let prompt = self.follow.ours().iter().next().map(|key| key.turn);
        self.ownership.update(self.follow.replicas(), prompt);
        if self.is_taken_over() {
            return Ok(());
        }
        for line in activity(self.follow.replicas(), &mut self.printed) {
            self.say(line);
        }
        let turn_ids = self.follow.acknowledgeable();
        if !turn_ids.is_empty() {
            let action = Action::AcknowledgeRestoration {
                session_id: self.root().id(),
                turn_ids,
            };
            if let Err(error) = self.send(RequestId::new_v4(), action) {
                tracing::warn!(%error, "could not acknowledge a restoration");
            }
        }
        if self.ownership.standing() == Standing::Ours {
            // A Cancel on its way dismisses the review.
            if self.root().plan_review().is_some() && !self.interrupted {
                return Err(format!(
                    "a plan waits for review; answer it with\n{}",
                    self.resume_command()
                ));
            }
            self.decide();
        }
        Ok(())
    }

    /// Denies the calls and declines the questions of this run that wait for a person.
    fn decide(&mut self) {
        let decisions = decisions(self.follow.replicas(), self.ownership.older_subagents());
        // One that a Review took over and handed back waits anew.
        self.decided
            .retain(|item| decisions.iter().any(|(waits, _)| waits == item));
        for (item, request) in decisions {
            if self.decided.insert(item)
                && let Err(error) = self.request(RequestId::new_v4(), request)
            {
                tracing::warn!(%error, "could not send a decision");
            }
        }
    }

    /// Why a run whose Daemon the user stopped fails.
    fn daemon_stopped(&mut self) -> String {
        let resume = self.resume_command();
        if self.may_still_run() {
            format!("{DAEMON_STOPPED}\n{MAY_STILL_RUN}\n{resume}")
        } else {
            format!("{DAEMON_STOPPED}\n{resume}")
        }
    }

    /// Why a run whose root works for someone else fails.
    fn taken_over(&self, prompt_taken_up: bool) -> String {
        let work = "other work started in this session; it was left running";
        let resume = self.resume_command();
        if prompt_taken_up {
            format!("{work}\n{resume}")
        } else {
            format!("{work}\n{MAY_STILL_RUN}\n{resume}")
        }
    }

    /// A write that fails closes the connection, so a Daemon that can be reached again is about
    /// to be, and what was being sent is sent again where it is still due.
    fn unless_reachable(&self, sent: io::Result<()>) -> io::Result<()> {
        match sent {
            Err(error) if self.reach.is_none() => Err(error),
            _ => Ok(()),
        }
    }

    fn is_taken_over(&self) -> bool {
        matches!(self.ownership.standing(), Standing::TakenOver { .. })
    }

    fn send(&self, id: RequestId, action: Action) -> io::Result<()> {
        let session_id = self.root().id();
        self.request(id, RequestParams { session_id, action })
    }

    /// Sends `request`, to the root or to one of its Subagents.
    fn request(&self, id: RequestId, request: RequestParams) -> io::Result<()> {
        self.sending.send(&ClientMessage {
            id,
            call: ClientCall::Request(request),
        })
    }

    /// Writes one line to stderr. A stderr that is closed does not stop the run.
    fn say(&mut self, line: impl Display) {
        let _ = writeln!(self.stderr, "{line}");
    }

    fn root(&self) -> &Session {
        self.follow.replicas().root()
    }

    fn resume_command(&self) -> String {
        format!("miso --resume {}", self.root().id())
    }
}
