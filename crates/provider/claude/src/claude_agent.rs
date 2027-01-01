//! Miso's model calls served by the user's own Claude Code, through `crates/claude-agent`.
//!
//! One `claude` process per Session is kept between Provider Calls. It is only a cache: the
//! Session holds the whole conversation, so a process may be lost at any time (ADR-0019).
//!
//! The stream of a call owns the process while the call runs and parks it at `Done`. A stream
//! dropped before that drops the process with it, which kills it. A process parked idle is closed
//! after `IDLE_CLOSE`; one waiting on tools is not closed by time.

use async_stream::stream;
use claude_agent::{ClaudeProcess, Error, StartOptions, SystemPrompt, ToolDef};
use events::{EventMapper, provider_error};
use futures::Stream;
use history::{Next, Seen, replay};
use miso_core::credentials::CredentialStatus;
use miso_core::projection::PromptProjection;
use miso_core::provider::trait_def::Provider;
use miso_core::provider::types::{CallPurpose, CallScope, ProviderEvent};
use miso_core::spawn_lock::SPAWN_LOCK;
use miso_core::types::{CallSettings, Effort};
use std::collections::HashMap;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Duration;
use uuid::Uuid;

mod events;
#[cfg(any(test, feature = "test-support"))]
pub(crate) mod fake_claude;
// Exported only for tests that drive the real loop.
#[cfg_attr(not(any(test, feature = "test-support")), allow(unreachable_pub))]
pub(crate) mod history;

/// The in-process MCP server that offers Miso's tools.
const MCP_SERVER: &str = "miso";
/// Well under the 30 s an Auto Approval review has in all; a start takes under a second.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(15);
/// What `claude` gets, after a SIGTERM, to save a login it has just refreshed (it needs under
/// 2 s) before it is killed.
const STOP_GRACE: Duration = Duration::from_secs(3);
/// Claude Code cuts a longer tool description.
const MAX_DESCRIPTION_CHARS: usize = 4096;
/// How long a process may wait idle, once parked, before it is closed.
const IDLE_CLOSE: Duration = Duration::from_secs(5 * 60);
const RUNNING_IN_MISO: &str = "You are running in Miso through Claude Code.";

/// Where a Session's process waits between calls: empty while a call runs.
type Slot = Mutex<Option<Live>>;

pub struct ClaudeAgentProvider {
    claude_code_prompt: bool,
    /// Each conversation call makes a new slot, and only the map keeps it alive. So a stream that
    /// finishes after its Session ended, or after a newer call began, has nowhere to park.
    slots: Mutex<HashMap<Uuid, Arc<Slot>>>,
}

impl std::fmt::Debug for ClaudeAgentProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClaudeAgentProvider")
            .field("claude_code_prompt", &self.claude_code_prompt)
            .finish_non_exhaustive()
    }
}

/// A running process, how it was started and what it has seen.
struct Live {
    process: ClaudeProcess,
    options: StartOptions,
    seen: Seen,
    /// The uuid of the user text the latest call wrote to it, if that call wrote any.
    sent: Option<String>,
}

impl ClaudeAgentProvider {
    /// `claude_code_prompt` adds Miso's prompt to Claude Code's own; without it Miso's replaces it.
    pub fn new(claude_code_prompt: bool) -> Self {
        Self {
            claude_code_prompt,
            slots: Mutex::default(),
        }
    }

    /// Takes the Session's parked process, and gives the slot to park one in after this call.
    fn begin_call(&self, session_id: Uuid) -> (Option<Live>, Weak<Slot>) {
        let slot = Arc::new(Slot::default());
        let next = Arc::downgrade(&slot);
        let previous = lock(&self.slots).insert(session_id, slot);
        (previous.and_then(|slot| lock(&slot).take()), next)
    }

    fn start_options(
        &self,
        scope: &CallScope,
        projection: &PromptProjection,
        settings: &CallSettings,
    ) -> StartOptions {
        let prompt = system_prompt(projection);
        StartOptions {
            env: scope
                .env
                .iter()
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect(),
            directory: scope.workspace_root.clone(),
            model: settings.model.model().to_owned(),
            effort: settings
                .reasoning_effort
                .map(Effort::as_str)
                .map(str::to_owned),
            mcp_server: MCP_SERVER.into(),
            tools: projection
                .tool_definitions()
                .iter()
                .map(|definition| ToolDef {
                    name: definition.name.clone(),
                    description: definition.description.clone(),
                    input_schema: definition.parameters.clone(),
                })
                .collect(),
            system_prompt: if self.claude_code_prompt {
                SystemPrompt::Append(prompt)
            } else {
                SystemPrompt::Replace(prompt)
            },
            handshake_timeout: HANDSHAKE_TIMEOUT,
            stop_grace: STOP_GRACE,
        }
    }
}

impl Provider for ClaudeAgentProvider {
    async fn stream(
        &self,
        scope: &CallScope,
        projection: &PromptProjection,
        settings: &CallSettings,
    ) -> Pin<Box<dyn Stream<Item = ProviderEvent> + Send>> {
        let (parked, slot) = match scope.purpose {
            CallPurpose::Conversation => self.begin_call(scope.session_id),
            // A process of its own, parked nowhere: the Session's is left alone.
            CallPurpose::Review => (None, Weak::new()),
        };
        let options = self.start_options(scope, projection, settings);
        Box::pin(call(parked, slot, options, projection.clone()))
    }

    fn end_session(&self, session_id: Uuid) {
        let slot = lock(&self.slots).remove(&session_id);
        drop(slot);
    }
}

/// One Provider Call. Nothing runs until the stream is polled.
fn call(
    parked: Option<Live>,
    slot: Weak<Slot>,
    options: StartOptions,
    projection: PromptProjection,
) -> impl Stream<Item = ProviderEvent> + Send {
    stream! {
        let continued = parked.and_then(|live| live.catch_up(&options, &projection));
        // A parked process may have died unnoticed. Until it replies, a new one can take over.
        let mut replaceable = continued.is_some();
        let mut live = match continued {
            Some(live) => live,
            None => match Live::start(&options, &projection).await {
                Ok(live) => live,
                Err(error) => {
                    yield ProviderEvent::Error(provider_error(&error));
                    return;
                }
            },
        };
        let mut mapper = EventMapper::answering(live.sent.clone());
        let mut last = loop {
            let events = match live.process.next().await {
                Ok(message) => mapper.on_message(message),
                Err(error) if replaceable => {
                    tracing::debug!(%error, "claude process lost between calls");
                    replaceable = false;
                    mapper = EventMapper::default();
                    match Live::start(&options, &projection).await {
                        Ok(started) => {
                            live = started;
                            mapper = EventMapper::answering(live.sent.clone());
                            Vec::new()
                        }
                        Err(error) => mapper.on_error(&error),
                    }
                }
                Err(error) => mapper.on_error(&error),
            };
            for event in &events {
                replaceable = false;
                live.seen.record(event);
            }
            if mapper.is_finished() {
                break events;
            }
            for event in events {
                yield event;
            }
        };
        let terminal = last.pop();
        for event in last {
            yield event;
        }
        // Parked before `Done` is out: the loop drops the stream once it has it.
        if matches!(terminal, Some(ProviderEvent::Done { .. }))
            && let Some(parked) = slot.upgrade()
        {
            let waiting = live.seen.is_waiting();
            *lock(&parked) = Some(live);
            if !waiting {
                close_when_idle(slot);
            }
        }
        if let Some(event) = terminal {
            yield event;
        }
    }
}

impl Live {
    /// Starts a process and replays the whole conversation to it.
    async fn start(options: &StartOptions, projection: &PromptProjection) -> Result<Self, Error> {
        let process = ClaudeProcess::start(options.clone(), &SPAWN_LOCK).await?;
        let (text, seen) = replay(projection);
        let sent = Some(process.send_user(&text)?);
        Ok(Self {
            process,
            options: options.clone(),
            seen,
            sent,
        })
    }

    /// Gives the process what is new in `projection`. `None` ends it: it was started otherwise,
    /// knows another history, or takes no more input. The cause is logged, never any content.
    fn catch_up(self, options: &StartOptions, projection: &PromptProjection) -> Option<Self> {
        if self.options != *options {
            return given_up("launch settings changed");
        }
        let (text, results, seen) = match self.seen.advance(projection) {
            Next::Answer {
                results,
                text,
                seen,
            } => (text, results, seen),
            Next::Send { text, seen } => (Some(text), Vec::new(), seen),
            Next::Rebuild => return given_up("history differs"),
        };
        // Before the results, so that one reply covers both.
        let sent = text
            .map(|text| self.process.send_user(&text))
            .transpose()
            .and_then(|sent| {
                results
                    .iter()
                    .try_for_each(|result| self.process.answer_tool(&result.id, &result.output))
                    .map(|()| sent)
            });
        match sent {
            Ok(sent) => Some(Self { seen, sent, ..self }),
            Err(Error::CallCancelled(_)) => given_up("call given up"),
            Err(_) => given_up("input closed"),
        }
    }
}

fn given_up(cause: &str) -> Option<Live> {
    tracing::debug!(cause, "claude process given up");
    None
}

/// Closes the process in `slot` after `IDLE_CLOSE`. The next call makes a new slot, so it ends this
/// timer's hold on the process by itself, and a timer never closes a newer process. The task
/// holds no process, and ends with the runtime.
fn close_when_idle(slot: Weak<Slot>) {
    tokio::spawn(async move {
        tokio::time::sleep(IDLE_CLOSE).await;
        let closing = slot.upgrade().and_then(|slot| lock(&slot).take());
        drop(closing);
    });
}

fn system_prompt(projection: &PromptProjection) -> String {
    let context = projection.system_context().rendered().trim();
    let cut = projection
        .tool_definitions()
        .iter()
        .filter(|tool| tool.description.chars().count() > MAX_DESCRIPTION_CHARS)
        .map(|tool| {
            format!(
                "The description of the tool `{}{}` is cut short where it is defined. In full:\n{}",
                claude_agent::tool_prefix(MCP_SERVER),
                tool.name,
                tool.description
            )
        });
    Some(context)
        .filter(|context| !context.is_empty())
        .into_iter()
        .chain([RUNNING_IN_MISO])
        .map(str::to_owned)
        .chain(cut)
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// Never held across an await.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Claude Code's status: a best guess from the `PATH` of `get_env`, since the lookup at launch
/// uses the Session's. Claude Code holds its own login.
pub fn credential_status(mut get_env: impl FnMut(&str) -> Option<String>) -> CredentialStatus {
    let path = get_env("PATH").map(|path| vec![("PATH".into(), path.into())]);
    match claude_agent::find_claude(&path.unwrap_or_default()) {
        Some(_) => CredentialStatus::Available,
        None => CredentialStatus::Missing {
            hint: "`claude` not found on the Daemon's PATH; install Claude Code".into(),
        },
    }
}

#[cfg(test)]
mod tests;
