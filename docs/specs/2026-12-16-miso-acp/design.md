# `miso acp`: Miso as an ACP Agent

Spec 4 of 4 for [ADR-0015](../../adr/0015-agent-daemon-and-client-protocol.md) (bead miso-qk46.9). It builds on [Agent Daemon and the TUI as a Client](../2026-12-01-agent-daemon/design.md).

## Problem

- Only the TUI can drive the Daemon. Someone who works in an editor has to leave it to prompt Miso, approve a Shell Call or read a diff.
- Editors such as Zed host agents over the Agent Client Protocol (ACP), which Miso does not speak.
- ADR-0015 names `miso acp` as the one part of the daemon design still missing.

`miso acp` is a stdio process that the editor starts. It is an ACP agent to the editor and an ordinary Client of the Daemon, so editor threads and TUI Sessions are the same Sessions.

## Scope

**In scope:** prompting with streamed output, Shell approvals, cancel, listing and reopening Sessions, model, mode, Yolo Mode and Auto Approval options, the question tool, Subagents as child threads, and the Directory Trust question.

**Out of scope:** ACP v2, `_miso` extensions, images and embedded resources, MCP servers from the editor, the client's `fs/*` and `terminal/*` methods, `session/delete`, `close`, `fork`, `set_title` and `options`, editing Permission Rules, approval notes, a reasoning effort option, cancelling a single subagent, the ACP Registry listing, Prompt Timeout.

## Constraints

- ACP **v1 only**. v2 is in Preview, and Zed tries it only behind `acp-beta`.
- **No custom `_miso` extensions.**
- A folder with no trust decision is **asked about once in the editor**. Directory Trust stays the user's decision (ADR-0018, unchanged).
- **Compare and send**: each update is the difference between the Replica and what the editor has already been sent.
- A prompt is finished **when everything settles**, background Subagents and the answer to their results included.
- Closing a thread or the editor **never stops work**; only Stop does.
- **Yolo Mode and Auto Approval** are shown as toggles, because both are saved with a Session.
- The model picker lists **every signed-in provider**.
- ADR-0015: no shared memory, one writer per Session, first decision wins, turns outlive Clients.
- ADR-0003: parse editor input once, at the edge. ADR-0008: `src/acp` never imports `ui` or `provider`.

## Context

### How others do it

- **Codex:** a separate adapter over its app-server that appears to serve ACP v1 and v2 (from its file names; not read). Its app-server saves an undecided folder as trusted when the thread can write to it. Miso asks instead.
- **OpenCode:** v1 only in the June 2026 source, with list, load, resume, fork and close, and no trust handling in its ACP code.
- **Zed:** its v1 client advertises forms, subagents, on/off options and plans.

### Research

| Concern | Existing solution | Decision | Current requirement |
|---|---|---|---|
| Connect, auto-start, open, attach | `Client::open_session` (`src/client.rs`), no UI code | reuse | Be a Client of the Daemon |
| Waiting for updates | `Client::drain`, polled once per frame | modify | `miso acp` has no frame loop |
| Follow a Session | `Replica` (`src/agent/replica.rs`), no IO | reuse | Stream a turn |
| Several threads per process | one root per Daemon connection | reuse: one connection per thread | Several editor threads |
| List Sessions | `SessionStore::latest` and `probe_log`; no Protocol call | modify the store, new call | US-4 |
| Trust | `TrustStanding`, `SetSetting(ProjectTrust)`; only the TUI asks | reuse | US-8 |
| Models | `config::models_for_provider`; provider statuses from `/config` | reuse | US-5 |
| Yolo Mode, Auto Approval | `SetYolo`, `SetAutoApproval`; saved with the Session | reuse | US-5 |
| Cancel | `Cancel{turn_id}` on the root also stops its Subagents | reuse | US-3 |
| Session changes as ACP updates | none | new | US-1 |

## User Stories

All are *must*.

- **US-1 Prompt.** Given a thread, when I send a prompt, then text, reasoning, tool calls, the todo plan and usage stream in, and `session/prompt` answers when everything has settled, Subagents included.
- **US-2 Approve.** When a call awaits the user (only Shell Calls ask today; `write` and `edit` run without approval), the editor offers Allow once, Always allow (only when the call offers rules) and Reject. If another Client decides first, the editor's request is cancelled and its late answer is ignored.
- **US-3 Cancel.** `session/cancel` stops the turn, and the prompt answers `cancelled`.
- **US-4 Share Sessions.** `session/list` shows root Sessions, including those from the TUI. `session/load` replays one, and `session/resume` attaches without a replay. Turns made in the TUI meanwhile appear live.
- **US-5 Model, mode, Yolo Mode and Auto Approval.** All four are config options, the last two as on/off toggles. A change made in the TUI updates the editor. A refused change returns an error and leaves the value alone.
- **US-6 Questions.** A question appears as a form. Dismissing it declines the question.
- **US-7 Subagents.** Each Subagent is a child thread, and its approvals appear there. If the editor does not support child threads, the approvals are raised on the parent.
- **US-8 Trust.** The first thread in an undecided folder shows a Trust / Don't trust form. The answer is saved and applies to that thread. Dismissing it saves nothing, and the folder acts as untrusted. HOME and its ancestors are never asked about.
- **US-9 Turns outlive the editor.** When stdin closes, the process exits and the Daemon finishes the turn.

## Architecture

```
editor ⇄ stdio ⇄ SDK ⇄ acp::agent ─┬─ thread 1 ⇄ Daemon connection (one root + its children)
                                    └─ thread 2 ⇄ Daemon connection
```

A Daemon connection holds one root, so each ACP thread gets its own connection.

| Unit (`src/acp/`) | One job | IO |
|---|---|---|
| `agent` | Register the ACP handlers, negotiate v1, and route by session id | yes |
| `thread` | Own one connection, the root's Replica and its open editor requests; match prompts to their replies | yes |
| `threads` | Hold the editor connection's open threads by Session id, and open each on a Daemon connection of its own | yes |
| `replicas` | Fold the root's updates into its Replica, and track which Subagents are unfinished | pure |
| `requests` | Track what the editor was asked about each call or set of questions that waits on the user, and withdraw a request that no longer waits as asked | withdraws through the SDK's cancel handles |
| `prompt` | Given what a thread has seen, decide whether a prompt has ended and how | pure |
| `sent` | Given a Session and the record of what was sent, return the ACP updates and the new record | pure |
| `convert` | Map single values: tool item, approval, question, config options, prompt blocks | pure |

**Reused as they are:** `Client::open_session` (`src/client.rs`), `Replica` (`src/agent/replica.rs`), `TrustStanding` (`src/config/trust.rs`), `config::models_for_provider` (`src/config.rs`).

**Existing modules that grow:**

| Module | Gains |
|---|---|
| `src/cli.rs`, `src/main.rs` | The `acp` subcommand; log role `acp` (any process but the Daemon is tagged `tui` today) |
| `src/protocol/message.rs`, `src/daemon/server.rs` | The `sessions` call |
| `src/session_store/lookup.rs`, `log/probe.rs` | Listing; the scan is shared with `latest()`, and the probe also reads the first User Turn's text for a title |
| `src/client.rs` | A blocking receive beside the per-frame `drain()` |

The agent loop and `src/ui` do not change. `src/acp` imports neither `ui` nor `provider`.

**Dependency:** `agent-client-protocol` pinned with `=` (5.9.0 at the time of writing) with the `stdio` feature. SDK types stay inside `src/acp`.

### Compare and send

- The record holds, per item, the length of text sent and the last tool state sent, plus the last plan, usage, config options and title.
- ACP message and tool call ids are Miso's item ids, so live updates and replays agree.
- Turns shared with the last compared Session (same pointer) are skipped, so a text chunk does not walk a long Session.
- `load` starts from an empty record. `resume` starts from a record that already covers the Snapshot. After `Lagged`, the existing record is compared with the new Snapshot.
- Text already sent cannot be taken back in v1. If an item's text is no longer an extension of what was sent, that item is left as it is and a warning is logged.

### Prompt lifetime

1. `session/prompt` sends `SubmitComposer`. Its `Accepted` seqs name the User Turn.
2. A user item is ours when its log line carries our `request_id`, whether the line arrives before or after the reply. Ours are not echoed to the editor; the others, from other Clients, are sent as `user_message_chunk`. This is decided per item. After a fresh Snapshot (PR 2, once a thread can attach again; decisions.md T10), an unmatched prompt is matched by its item text.
3. The prompt answers when its User Turn has been taken up and everything has settled: the root has no queued turn, open turn or open tool item, no Subagent is unfinished, the reply to what the loop last took up has begun, and no Delegated Result is waiting to be answered. A call parked on an approval or question keeps it open, so `Session::is_executing` alone is not the test. A Delegated Result that will not be delivered without new input does not hold it open.
   - Finished: `end_turn`.
   - Interrupted or cancelled, by any Client: `cancelled`. The outcome is read from the last Assistant Turn once settled, because steering also leaves Interrupted turns. The turn's recorded cause tells them apart. A decision or an answer with a prompt queued, and Send Now, are steering and not a Cancel. A stop before the steered reply begins is a Cancel too. Dismissing a Plan Review, approving it with a clean context (the build runs in another Session) and leaving Plan Mode end the turn as a Cancel does.
   - A live error that stopped the prompt's own turn with no Cancel behind it (the turn was taken back, fell back to the queue or was interrupted), or a `Rejected` or `Failed` reply: a JSON-RPC error with its message. The error is judged when it arrives. One that stops no turn of the prompt, such as a refused setting or a garbled tool call, ends nothing. The error that says the log could not be written ends every open prompt, because no more lines come. Between a steering interrupt and the first event of the turn it queued, any live error fails the steered prompt: the Session is then as after a failed stream, and a live error names no request.
   - A file or Skill that cannot be loaded, seen as our item in the Pending Restorations: an error with the `PreparationFailed` reasons.
4. A prompt sent while work is running is queued as steering, as in the TUI.
5. `session/cancel` sends `Cancel` for the latest turn. Once it is accepted and the lines it committed have arrived, the prompts it stopped answer `cancelled` without waiting for the settle test. A prompt still queued runs on, as in the TUI, except when the call it stopped had not begun: the Agent then removes that User Turn and the Ready ones queued behind it and queues their text as Pending Restorations for the Client that sent the Cancel, so each such prompt ends as rule 6 says. The editor already holds the text it sent, so nothing is sent again.
6. A User Turn that is taken back (Submitting, Ready, Pending or Materializing, then gone) or a User Turn or Delegated Result that falls back from Submitting to Ready or Pending no longer holds the prompt. It ends as `cancelled` after a Cancel by any Client, else as an error. The loop then gives up starting, so the same ends every prompt whose own turn is Ready, whoever's turn fell back; one still loading runs when its load ends.
7. If a Cancel restores queued text, the thread acknowledges the restoration so that it does not reappear in a TUI, but only when every item in it is ours and the root has a turn: a root with none keeps its log only for its restorations, so acknowledging the last deletes it and closes the Session. It is acknowledged with the next change that leaves the root a turn.

These rules are a pure state machine in `src/acp/prompt.rs`.

## API Design

| ACP | Miso |
|---|---|
| `initialize` | v1; advertises `loadSession` and session `list` and `resume`; no auth methods. `close` is not advertised: v1 says it MUST cancel running work, which could be a TUI's turn (ADR-0015) |
| `session/new {cwd}` | the trust step, then `open{New}` and `attach`; returns config options |
| `session/load`, `session/resume` | the trust step, then `open{Resume}` with the given `cwd` and `attach`; `load` sends the replay before it answers |
| `session/list {cwd?}` | new `sessions` call; newest first |
| `session/cancel` | `Cancel{latest turn}` |
| `session/set_config_option` | `model` → `SetModel`, `mode` → `SetMode`, `yolo` → `SetYolo`, `auto_approval` → `SetAutoApproval` |
| `request_permission` | `ToolApproval`: `allow_once` → Approve, `allow_always` → Remember, `reject_once` → Deny |
| `elicitation/create` | `QuestionResponse`: one choice field and one optional note field per question; decline or cancel → Declined |
| `available_commands_update` | User-invocable Skills |

**Tool calls**
- `edit` sends a diff from `old_string` and `new_string`. `write` sends a diff with no old text. Both include the file location.
- `read` sends the file location with the line it starts from, so an editor can follow the agent.
- `shell` sends its command and output, updated as it runs.
- Others send their text output.
- Status: waiting → `pending`; Running → `in_progress`; Completed → `completed`; Failed, Denied, Cancelled and Interrupted → `failed`.

**Approvals.** The editor is asked only once a call is waiting on the user, not while the Decision Model is reviewing it. An Unsandboxed Request shows its Justification. A `cancelled` outcome sends no decision.

**Prompt content.** Text is passed through. A `file://` link inside the Workspace Root becomes an `@path` File Reference; any other link becomes its URI.

**Built-ins.** `/clear`, `/quit`, `/provider`, `/config` and the Client-only built-ins are refused with a message and never sent, because `/clear` would move the connection to another Session under the same ACP id.

**Models.** The options are grouped by provider: `models_for_provider` for every provider with a credential, plus the active model. The thread itself submits `/config` when a Session opens to read the provider statuses; it changes nothing and, unlike `/provider`, is answered mid-turn. Picking another provider's model mid-turn is refused by the Agent; the editor gets that error and the option keeps its value.

**Subagents.** `ChildStarted` sends `subagent_update` before anything else for that child, and `ChildEnded` sets its state to idle. Children advertise no capabilities.

**Without editor support:** no on/off options → a message when a Session opens with Yolo Mode or Auto Approval on; no forms → the questions of a turn that took up one of the thread's prompts are declined; any other, such as a TUI's or one a loaded Session already holds, is left for a Client that shows it, so with none attached a prompt sent meanwhile waits behind it until Stop; an undecided folder stays untrusted; no child threads → the Subagent stays a tool call on the parent.

### New Daemon call

`sessions {cwd: Option<PathBuf>}` → `Sessions([{id, launch_directory, title: Option<String>, updated_at}])`

- It needs `hello` but not an open root.
- It lists root Sessions that have at least one turn. `cwd` matches the Launch Directory, and without it every Project is listed.
- An unreadable log is skipped with a warning.
- A title is the first prompt's text (for a turn that builds an Approved Plan, the plan's first heading, else its file name), cut to 256 characters, so that a long prompt cannot push the answer over the Protocol's line limit. A Session whose Launch Directory is not UTF-8 is left out with a warning.
- It is an additive method, so `MIN_SUPPORTED` stays. An older Daemon answers `method not found`, which the editor sees as "run /restart in miso to update the daemon".

### Trust step

It runs only when the Sandbox is active and the folder is `Undecided`. The question is asked before the stored Session is first opened, on a temporary new Session:
1. Open and attach a new Session, which brings the saved decisions (the Live Config), then ask with a form attached to the `session/new`, `load` or `resume` request. If it is dismissed, or the editor has no forms, stop here: nothing is saved and the thread continues untrusted. For `session/new` the Session just opened is the thread's.
2. Send `SetSetting(ProjectTrust(key, answer))`.
3. Wait until the Live Config shows the decision, because a save is accepted before it is written.
4. On the same connection, open and attach the Session the editor asked for: for `load` and `resume`, the stored one for the first time; for `session/new`, a fresh one if the answer was Trust. A Don't trust answer needs no reopening.

If the save fails, the thread continues untrusted and says so. If the stored Session is already live in another Client, or has another Workspace Root, the thread says the answer applies when it next starts. HOME and its ancestors are never asked about.

**No fallback.** The form is sent as ACP v1 allows, and the editor is trusted to show it as suits its context. An editor that does not advertise forms continues untrusted (step 1).

### Failures

- **Daemon stopped by the user** (`miso stop`): every running or held prompt and option change ends with "the daemon stopped", open requests are withdrawn, and nothing connects again by itself. The same holds when a thread is connecting as the user stops it. An option change is refused and a Cancel does nothing. The next prompt connects again, held as after a lost Daemon and with the same restores, a Session with no turns under its own id included. If that fails, the prompt ends with the reason and a later one tries again.
- **Daemon lost:** keep trying to connect for up to 60 seconds, as `miso -p` does, then compare against the new Snapshot. Prompts, option changes and approval answers sent meanwhile are held and handled in order once the thread is back and what it restores is answered; a Cancel ends the held prompts unsent and goes at once. A Cancel the lost connection never answered is sent again first, under its own request id, so that a Daemon that had acted on it does not act again; it is not sent when the Session already shows the stop. The thread asks for the Mode it was showing again, also after a second drop before that took effect, unless another Client or the plan flow changed it or the Session has work to continue. A held prompt is sent only once every restore or pick of a Mode or Model ahead of it is accepted, and only into the Mode and Model the editor showed or picked. Otherwise it ends at once with an error that says which of the two could not be restored or changed: the Daemon refuses the restore or the pick, another drop loses the reply to a pick, the Mode no longer exists, or the Session is left in another Mode or Model, such as one another Client set. An ordinary restart mid-answer is no such case: the root has not said its Mode yet, and logged the one shown. Prompts behind a later held pick of that same option wait for that pick instead. A Stop gives up what was waited for: a prompt sent after it runs in the Mode and Model the thread then has, even if the Daemon refuses what was given up. The thread goes on in the values it has and later prompts are sent. Each held pick of a Mode or Model is answered before what was held behind it is sent, and a Cancel while the Daemon may be switching provider is sent even when nothing runs, so that the switch is abandoned. An approval or question whose answer may have been lost with the connection is asked again if it still waits. A Session is resumed from its Workspace Root. A running prompt stays open and ends when the recovered turn settles, so Stop still works on it. It also ends if the daemon does not come back, or if the loaded root will not answer it: cancelled after the user's stop, else failed with the reason (too many cut-offs, no Mode to go on in, or a send that has already failed). The Client sends no prompt again; recovery sends what was not answered. A Session with no turns has no log: it is reopened as an empty one under its id (`OpenStart::Empty`), on the Model it had. A daemon that predates that refuses, and the thread's later calls fail. If the daemon does not come back, they fail too.
- **Daemon cannot start**: the error names the log path. A missing credential does not stop it: the thread opens, and the error shows there.
- **Stdout carries only ACP.** Logs go to `miso.log`.

## Data Model

No change to the Session Log or `miso.toml`. The record of what was sent lives in memory only.

## Trade-offs

- **v1 has no "busy" state.** A turn started in the TUI streams into the editor, but the editor may show the thread as idle.
- A `write` over an existing file shows as a new file, because Miso does not keep the old content.
- MCP servers sent by the editor are ignored with a warning; Miso has no MCP yet.
- The Daemon uses the credentials of whichever Client started it (existing behaviour).
- A prompt stays open until the whole Session settles, so turns queued from a TUI meanwhile hold it open too.
- `!command` is sent as ordinary text; User Shell Calls stay in the TUI.
- `session/list` is not paged.
- Without `close`, each opened thread keeps its Daemon connection and live root until the editor exits.
- A model or mode picked in the editor applies to that Session only and is not saved as the default.
- **Rejected:** translating each event, which needs separate paths for replay and catching up; and serving ACP inside the Daemon, which ADR-0015 already decided against.

## Delivery

Two PRs:

1. **Core thread:** prompts, Stop, list, load and resume, Shell approvals and questions. It is tried by hand in Zed before it merges.
2. **The rest:** model, mode, Yolo Mode and Auto Approval options, Subagents as child threads, the trust question, recovery and the docs.

Until the second PR, a Subagent's approval is answered in the TUI, an undecided folder stays untrusted without a question, a lost Daemon or a lag fails the thread with an error, and `miso acp` is undocumented.

## Documentation to change during implementation

- ADR-0015: `_miso` extensions are not used.
- `CONTEXT.md`, `docs/usage.md` (Zed setup) and `AGENTS.md`.
- `docs/usage.md` and ADR-0018 say the `write` and `edit` tools "prompt as before"; they never ask for approval. File a bead to correct them.

## Verification

- **`sent` and `convert` (pure):** sending a Session piece by piece and loading it whole give the same content and ids; comparing twice sends nothing the second time; a table covers every tool status and kind.
- **`thread`:** an SDK client over `Channel::duplex()` with a scripted Daemon: prompt, approval won by another Client, cancel, queued prompt, question, child approval, `Lagged`, reconnect, and each trust standing.
- **Daemon:** `sessions` in the server and store tests: order, `cwd` filter, title, corrupt log, unimported record.
- **End to end (`tests/daemon`):** spawn `miso acp` on a temp runtime directory; initialize, create, list and load; check that stdout holds only JSON-RPC.
- **By hand in Zed:** add `miso acp` as a custom agent, then run a prompt, an edit diff, a Shell approval, a question and a subagent; share one Session with the TUI and import threads.
- `make lint` and `make test`.

## Spike answers

Run with a throwaway agent over `Channel::duplex()` and over real stdio (SDK 5.9.0, `stdio` feature). The code is not in the repo.

1. **Yes.** A v1 agent built with `Agent.v1()` runs over `Channel::duplex()` and over `Stdio::new()`; `initialize` answers `protocolVersion` 1 on both.
2. **Yes, with `SentRequest::cancel()`.** On the wire it is a plain `$/cancel_request` notification with the request's id, sent right after the request. The request is still answered once: an SDK client sees its `Responder::cancellation()` fire and answers `cancelled` (permission) or `cancel` (form); a client that answers `-32800` reaches the agent as an error. Whether Zed dismisses its dialog was not tried. If it does not, US-2's late answer is still ignored but the prompt stays on screen. Dropping a `SentRequest` sends the same cancel.
3. **Yes.** Notifications sent before `responder.respond` reach the editor before the response, whether sent from the handler or from one spawned task: they share one outgoing queue. Sending from another task is not ordered against the response.
4. **Yes (2026-12-19).** Zed shows a form scoped to the unanswered `session/new` while the thread is opening, with Submit, Decline and Cancel; tried with the built Trust step in a real undecided folder.

### SDK facts for later tasks

- **Handlers.** `Agent.v1().on_receive_request(async move |req: T, responder, cx| ..., agent_client_protocol::on_receive_request!())`, likewise `on_receive_notification`, then `.connect_to(transport)`. `Agent.v1()` selects v1; handlers take `v1::schema` types. Handlers are `AsyncFnMut`, so they can own state.
- **Sending.** `cx.send_notification(SessionNotification::new(session_id, update))`; `cx.send_request(req)` returns a `SentRequest`.
- **Long work.** A handler holds the dispatch loop: no other message is processed until it returns, and `block_task()` inside one deadlocks. Move the `Responder` into `cx.spawn(async move { .. })` and answer from there; a spawned task that returns `Err` closes the connection.
- **Cancel and being cancelled.** `SentRequest::cancel()` (or `cancellation_handle()`); `responder.cancellation().cancelled().await` on the receiving side. A dropped responder of a cancelled request answers `-32800`.
- **Types.** None needs an unstable feature in this SDK: forms (`CreateElicitationRequest`, `ElicitationFormMode`, `ElicitationScope::{Session, Request}`, capability `client_capabilities.elicitation.form`), subagents (`SessionUpdate::SubagentUpdate`, capability `subagents`), boolean config options (`SessionConfigKind::Boolean`, capability `session.config_options.boolean`), plans (`SessionUpdate::Plan`, capability `plan`), and list, load and resume. The `unstable_*` features gate only fork, archive, rewind, cursors, `session/options`, prompt suggestions, status, quota, LLM providers, MCP over ACP, skills and end-turn usage; none is used. The `unstable` feature stays off.
