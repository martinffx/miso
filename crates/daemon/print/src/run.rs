//! One run: the prompt is sent, followed until it settles, and its answer printed.

use std::collections::HashSet;
use std::fmt::Display;
use std::io::{self, Write};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::Instant;

use miso_client::{
    Answer, ClientCall, ClientMessage, Follow, Inbound, REASON_GRACE, Receiving, Replicas,
    RequestParams, RpcError, Seated, Sending, ServerMessage, ServerResult,
};
use miso_core::protocol::{
    Action, Decision, QuestionId, QuestionResponse, Reply, RequestId, SubmissionId,
};
use miso_core::question::QuestionReply;
use miso_core::text::sanitize_terminal_text;
use miso_core::types::{ApprovalNote, ItemId, PipedText, Session};

use crate::activity::{Printed, activity, leftover};
use crate::answer::answer;
use crate::ownership::{Ownership, Standing};

const LOST: &str = "lost the connection to the daemon";
const NO_ANSWER: &str = "the model gave no answer";
/// Tells the model that a denial is not an objection.
const NOBODY: &str = "nobody is available to approve this call, because miso runs unattended; \
     this is not an objection to it";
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

/// Where a run writes.
pub struct Output<O, E> {
    pub stdout: O,
    /// A terminal gets the answer without control characters; anything else exactly as written.
    pub stdout_is_terminal: bool,
    pub stderr: E,
}

/// Sends `text`, which is not a built-in, and `piped` to the Session of `seated`, and blocks until
/// all the work they started has settled. Only the answer goes to stdout.
pub fn run(
    seated: Seated,
    text: &str,
    piped: Option<PipedText>,
    output: Output<impl Write, impl Write>,
) -> Ended {
    let Output {
        stdout,
        stdout_is_terminal,
        stderr,
    } = output;
    let (sending, receiving) = seated.client.split();
    let replicas = Replicas::new(*seated.snapshot);
    let mut run = Run {
        printed: Printed::before_prompt(&replicas),
        ownership: Ownership::before_prompt(&replicas),
        unanswered: None,
        decided: HashSet::new(),
        follow: Follow::new(replicas),
        sending,
        piped: piped.is_some(),
        stderr,
    };
    let ended = run
        .answer(receiving, text, piped)
        .and_then(|answer| print_answer(stdout, stdout_is_terminal, &answer));
    match ended {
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

struct Run<E> {
    follow: Follow,
    printed: Printed,
    ownership: Ownership,
    /// The request that submitted the prompt, until the Daemon accepts it. A refusal ends the
    /// prompt in `Follow`.
    unanswered: Option<RequestId>,
    /// The waiting calls and questions already denied or declined.
    decided: HashSet<ItemId>,
    /// Dropping it closes the connection, which ends the thread that reads.
    sending: Sending,
    /// Whether the prompt has piped text, which an older Daemon refuses.
    piped: bool,
    stderr: E,
}

impl<E: Write> Run<E> {
    /// Sends the prompt and follows it to its answer, or to the reason there is none.
    fn answer(
        &mut self,
        receiving: Receiving,
        text: &str,
        piped: Option<PipedText>,
    ) -> Result<String, String> {
        if self.follow.is_busy() {
            return Err(format!(
                "the session is still working or has a prompt waiting; finish that first with\n{}",
                self.resume_command()
            ));
        }
        let inbox = read_daemon(receiving)
            .map_err(|error| format!("could not read from the daemon: {error}"))?;
        self.submit(text, piped)?;
        let ended = self.settled(&inbox)?;
        let taken_over = matches!(self.ownership.standing(), Standing::TakenOver { .. });
        match ended {
            Answer::Finished => {}
            Answer::Cancelled => return Err("the prompt was cancelled".into()),
            Answer::Failed(reason) if taken_over => {
                return Err(format!("{reason}\n{}", self.resume_command()));
            }
            Answer::Failed(reason) => return Err(reason),
        }
        let answer = answer(self.root()).ok_or(NO_ANSWER)?;
        for line in leftover(self.follow.replicas(), &mut self.printed) {
            self.say(line);
        }
        Ok(answer)
    }

    fn submit(&mut self, text: &str, piped: Option<PipedText>) -> Result<(), String> {
        let id = RequestId::new_v4();
        self.unanswered = Some(id);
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
    fn settled(&mut self, inbox: &Receiver<Inbound>) -> Result<Answer, String> {
        // When a prompt that waits for a reason gives up: messages that change nothing do not
        // push it back.
        let mut deadline: Option<Instant> = None;
        loop {
            let older = self.ownership.older_subagents();
            let ended = self
                .follow
                .settle(|replicas| replicas.subagents_unfinished_besides(older))
                .pop();
            if let Standing::TakenOver { prompt_taken_up } = self.ownership.standing()
                && self.unanswered.is_none()
            {
                return Err(self.taken_over(prompt_taken_up));
            }
            if let Some((_, answer)) = ended {
                return Ok(answer);
            }
            let inbound = if self.follow.prompts().awaiting_reason() {
                let at = *deadline.get_or_insert_with(|| Instant::now() + REASON_GRACE);
                match inbox.recv_timeout(at.saturating_duration_since(Instant::now())) {
                    Ok(inbound) => inbound,
                    Err(RecvTimeoutError::Timeout) => {
                        deadline = None;
                        self.follow.prompts().quiet();
                        continue;
                    }
                    Err(RecvTimeoutError::Disconnected) => return Err(LOST.into()),
                }
            } else {
                deadline = None;
                inbox.recv().map_err(|_| LOST)?
            };
            self.receive(inbound)?;
        }
    }

    fn receive(&mut self, inbound: Inbound) -> Result<(), String> {
        match inbound {
            Inbound::Message(ServerMessage::SessionUpdate { session_id, update }) => {
                let changed = self
                    .follow
                    .apply(session_id, update)
                    .map_err(|gap| gap.to_string())?;
                if changed {
                    self.changed()?;
                }
            }
            Inbound::Message(ServerMessage::Result {
                id,
                result: ServerResult::Reply(reply),
            }) => {
                if self.unanswered == Some(id) && matches!(reply, Reply::Accepted { .. }) {
                    self.unanswered = None;
                }
                self.follow.prompts().replied(id, &reply);
            }
            Inbound::Message(ServerMessage::Error {
                id: Some(id),
                error,
            }) => {
                let reason = match error {
                    RpcError::InvalidParams(_) if self.piped => PIPED_UNSUPPORTED.to_owned(),
                    error => error.to_string(),
                };
                self.follow.prompts().refused(id, reason);
            }
            Inbound::Message(message) => tracing::warn!(?message, "an answer nobody waits for"),
            Inbound::Malformed(fault) => {
                tracing::warn!(%fault, "the daemon sent a line that is not a message");
                if let Some(id) = fault.id {
                    self.follow.prompts().refused(id, fault.to_string());
                }
            }
            Inbound::Disconnected(error) => {
                tracing::warn!(?error, "lost the daemon");
                return Err(LOST.into());
            }
        }
        Ok(())
    }

    /// The Sessions changed: says what is new, acknowledges the Pending Restorations that hold only
    /// this run's input, which no TUI would show, and decides what waits for a person. Whose work
    /// it is comes first, so that someone else's is left alone.
    fn changed(&mut self) -> Result<(), String> {
        let prompt = self.follow.ours().iter().next().map(|key| key.turn);
        self.ownership.update(self.follow.replicas(), prompt);
        if let Standing::TakenOver { .. } = self.ownership.standing() {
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
            if self.root().plan_review().is_some() {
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
        let waiting = self.follow.replicas().waiting();
        let mut decisions: Vec<(ItemId, RequestParams)> = Vec::new();
        for (session, tool, _) in waiting.approvals() {
            if !self.ownership.older_subagents().contains(&session.id()) {
                let action = Action::ToolApproval {
                    tool_item_id: tool.id(),
                    decision: Decision::Deny {
                        note: ApprovalNote::parse(NOBODY).ok(),
                    },
                };
                let session_id = session.id();
                decisions.push((tool.id(), RequestParams { session_id, action }));
            }
        }
        let session_id = self.root().id();
        for (tool_item_id, _) in waiting.questions() {
            let action = Action::QuestionResponse(QuestionResponse {
                id: QuestionId {
                    session_id,
                    tool_item_id,
                },
                reply: QuestionReply::Declined {},
            });
            decisions.push((tool_item_id, RequestParams { session_id, action }));
        }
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

    /// Why a run whose root works for someone else fails.
    fn taken_over(&self, prompt_taken_up: bool) -> String {
        let prompt = if prompt_taken_up {
            ""
        } else {
            "the prompt may still run there, so do not send it again\n"
        };
        format!(
            "other work started in this session; it was left running\n{prompt}{}",
            self.resume_command()
        )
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

fn print_answer(mut stdout: impl Write, is_terminal: bool, answer: &str) -> Result<(), String> {
    let written = if is_terminal {
        // The sanitizer turns tabs into spaces, so it is given what lies between them.
        let lines: Vec<_> = answer.split('\t').map(sanitize_terminal_text).collect();
        let answer = lines.join("\t");
        // The resume line must not join the answer's last line on the terminal.
        let end = if answer.ends_with('\n') { "" } else { "\n" };
        write!(stdout, "{answer}{end}")
    } else {
        stdout.write_all(answer.as_bytes())
    };
    written
        .and_then(|()| stdout.flush())
        .map_err(|error| format!("could not write the answer: {error}"))
}

/// Feeds what the Daemon sends to one channel, where a wait can have a deadline.
fn read_daemon(mut receiving: Receiving) -> io::Result<Receiver<Inbound>> {
    let (feed, inbox) = mpsc::channel();
    thread::Builder::new()
        .name("miso-print-reader".into())
        .spawn(move || {
            while let Some(inbound) = receiving.recv() {
                if feed.send(inbound).is_err() {
                    break;
                }
            }
        })?;
    Ok(inbox)
}
