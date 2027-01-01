# Agent

This context defines the language for the Agent-owned session model: durable sessions, ordered turns, durable items, steering input, and live state. This is part of Miso's single language: product-wide terms such as UI, Agent, Session, Turn, and Provider are defined once in the root `CONTEXT.md`.

## Language

**ACP Session**:
A Session whose external agent owns its conversation, tool execution and permissions. Continuing it requires access to the same conversation through its original ACP Profile.
_Avoid_: Claude Process, editor connection.

**Native Session**:
A Session where Miso chooses the tools, drives the model and can reconstruct the conversation from its Session Log.
_Avoid_: Native model, HTTP Session.

**Agent Definition**:
A startup-loaded name, description, prompt, optional identity color, and settings overrides used to launch a child. YAML frontmatter can supply the name; otherwise the filename supplies it. Built-in `general` inherits the delegating agent's settings.
_Avoid_: Session, live configuration.

**Subagent**:
A lasting child Session of a Delegating Session, with inspectable history. It is running, ending (main has not confirmed its last result) or idle, and works through Assignments one at a time. It can be stopped, and cannot delegate. When the root reopens, a Native Subagent continues an open Assignment in the Mode recorded in its own log. An ACP Subagent settles uncertain work as Interrupted. A new Assignment requires the same external conversation.
_Avoid_: Subagent Run, Parent Session, background shell task.

**Assignment**:
One piece of a Subagent's work, opened by a start, or by a message to an idle Subagent or a User Shell Call to an idle Native Subagent, and ending in one Delegated Result. Assignments are numbered from 0. A message to a running Subagent joins the open Assignment, as does a User Shell Call to a running Native Subagent. Its result holds only what the Assignment itself answered, and is completed only once every message sent to the Subagent has been answered. A stop ends the Assignment, and a message still queued waits for the next one.
_Avoid_: Task, run, job.

**Progress Nudge**:
A one-time reminder from Miso asking a Subagent to reconsider a pattern of prolonged exploration or repeated rewrites during an Assignment.
_Avoid_: Steering, warning, timeout.

**Message Delivery**:
How a message reaches a Subagent, answered at once as steered (sent to a running loop; one the loop ends without reading is held), started (an idle Subagent opened its next Assignment on it), held or refused with a reason. Main's message is plain text: nothing in it is read as a command or a File Reference. A Native Subagent reads the user's message as the user's own: its File References and Skill load there, in a User Turn of their own that main's text never joins. A Subagent takes each message once, by its Request Id, so a repeat does nothing. The user's `!cmd` is delivered the same way and runs in the Native Subagent. An ACP Subagent takes plain text between prompts, with literal File References. Miso refuses local commands and explicit Skills for that Subagent.
_Avoid_: send, post, forward.

**Held Message**:
A message waiting for a Subagent's next Assignment, because the Subagent is ending or starting again. It later settles: a new Assignment opens on it, or it is refused. A drain, or a result main could not record, refuses it.

**Confirmation**:
Main's word that a finished Subagent's result is in its own log, imported and flushed, or that main could not record it. Until it comes the Subagent is ending and still holds a slot of the limit, and it opens no further Assignment.

**Delegated Result**:
The outcome of one Assignment delivered to its Delegating Session: completed, failed, cancelled or interrupted, with any response text. It steers a Native Main at a tool boundary. An ACP Main takes waiting results together after the current prompt ends. A Subagent returns one per Assignment, so it can return many, and each adds only its own Assignment's usage to the Delegating Session's. Delivery to an ACP Main is Interrupted when the CLI might have received the result and Miso cannot tell. The result remains in the transcript and Miso never sends it again automatically.
_Avoid_: Child output, subagent reply.

**Delegated Message**:
The record in a Delegating Session's transcript of a message, User Shell Call or stop the user sent to a Subagent directly, named by the Request Id of that message. It is sending until it is delivered or not delivered (with the reason), and settles once. A stop is recorded only when it reaches a running Subagent. A message that has not reached its Subagent when the Delegating Session is cancelled, cleared or closed is not delivered, and starts nothing afterwards. One still sending when Miso stopped is settled when the Session is reopened: delivered if the Subagent had taken it, otherwise not delivered, and never resent. It is not a User Turn: it never steers, starts a Provider Call or ends a Current Run. Prompt Projection sends it to the model as a note that the user sent it directly, to whom and in what state, with no action asked and its text as data.
_Avoid_: Steering, User Turn, forwarded message.

**Delegating Session**:
The root Session that launched a Subagent. This relationship is distinct from compaction's Parent Session.
_Avoid_: Parent Session when referring to delegation ownership.

**Todo**:
An Agent-maintained work description with status `todo`, `in_progress`, or `done`.
_Avoid_: Beads issue, durable Item.

**Checklist**:
The Session's ordered, Agent-maintained list of current Todos, replaced as a whole by a successful `todo` call. It records current progress and survives continue and resume; historical Tool results retain their own snapshots.
_Avoid_: Project task tracker, shared task list, replayed tool history.

**User Turn intake**:
The Session-wide state for taking in user messages: the open accumulation, meaning the one User Turn still open to further input, and the Pending Restorations waiting for the Composer.
_Avoid_: Composer state, input queue.

**Pending Restoration**:
A Session entry retaining a removed User Turn's identity and ordered text until the UI acknowledges insertion into the Composer. It is excluded from conversation and Provider projections. A rejected User Turn becomes one, and so does a root's cancelled one and every User Turn of a root that a Cancel stops before the model's first Event. A User Turn holding a User Shell Call or an Approved Plan never becomes one.
_Avoid_: User Turn, persisted Composer draft.

**Source Hash**:
The SHA-256 of the complete raw file bytes used to produce a bounded File Reference snapshot. Optional Tool Item metadata used to deduplicate unchanged user-owned snapshots in Prompt Projection.
_Avoid_: Hash of truncated output, shared file cache.

**Instruction File**:
A supported `AGENTS.md` file, discovered once at startup from global or Project locations and loaded before Agent startup. Its contents are appended to the active Mode Prompt to form provider-facing System Context for future calls. Instruction Files do not become Turns, Items, or Session Log content.
_Avoid_: Prompt, User Turn, System Turn, durable Session history.

**Skill Invocation**:
A request to load a Skill through the `skill` tool, with a name and plain-text arguments, owned by the User Turn or Assistant Turn that requested it. The scheduler supplies its trusted user or model origin; the tool enforces the startup Catalog invocation flags. Accepted results retain the complete body, canonical base directory, arguments, and body SHA-256 in the requesting Turn.
_Avoid_: Mode switch, prompt replacement, Instruction File, active-skill state.

**User Turn Preparation**:
Transactional loading of requested skills and File References, including references in skill arguments, before inference. Both share call and aggregate output budgets. A rejected preparation restores the original input; every accepted skill invocation remains durable.
_Avoid_: Model-requested tool work, projection deduplication.

**User Turn**:
A Turn that carries one or more user-authored User Items.
_Avoid_: Prompt when referring to durable session history.

**User Item**:
One user-authored message inside a User Turn.
_Avoid_: Command payload, raw input line.

**Provider Call**:
One model request: its provider stream and the tool calls the stream assembles.
_Avoid_: Call state, stream state.

**Call Usage**:
The tokens and cost of one Provider Call. Its cost is Billed (the Provider charged it), Estimated (priced from model prices) or Unknown.
_Avoid_: Call stats, call metrics.

**Session Usage**:
A Session's running totals of Call Usage, including the usage of Subagents it has received, and the Context Fill of its last call. The totals are also kept per model; usage recorded before that has no model. A Subagent's usage counts toward its Delegating Session's totals once its Assignment settles; the total shown while a Subagent runs also includes what its open Assignment has spent so far.
_Avoid_: Session cost, usage stats.

**Turn Output**:
One Assistant Turn's output tokens, exact for finished Provider Calls and estimated from streamed text for the one streaming.
_Avoid_: Turn Usage (Usage means tokens plus cost).

**Context Fill**:
A Session's latest reported prompt against the model's input limit, or its input and output tokens against the context window when no input limit is known, as a percentage. Each Subagent has its own Context Fill.
_Avoid_: Context usage, context size.

**Context Breakdown**:
The estimated contributions of the projected prompt's parts to a Session's latest reported Context Fill, including output when it counts toward that fill.
_Avoid_: Context history, token audit.

**Model Catalog**:
The per-model prices and context windows from models.dev that the Agent reads to estimate a Provider Call's cost and to find its context window. It may not have loaded yet, or may lack a model.
_Avoid_: Price table, agent catalog (the Agent Catalog holds subagent definitions).

**Work**:
The tool calls, file-reference reads and User Shell Calls an Agent loop has in flight, and the Start latch that says whether the loop may start the next Provider Call.
_Avoid_: Pending work, in-flight state.

**Start latch**:
The flag in Work that says whether the Agent loop may start the next Provider Call.
_Avoid_: Start flag, provider gate.

**Active Choice**:
The Provider, Model, reasoning effort and Mode the next Provider Call uses. Only the Agent changes it, and a change to the Model may swap the Provider. A Session records its Mode once it has Turns. A root that is not stopped, given up or without a Mode, and has an open Assistant Turn, something still to send or a Subagent whose Assignment is open, starts in the recorded Mode if it still exists; any other start uses the Saved Default.
_Avoid_: Mode state.

**Pending User Turn**:
A durable User Turn queued for preparation before a future Provider call. It may accumulate Steering while Assistant work is active.
_Avoid_: Draft, Composer buffer, raw message queue.

**Materializing User Turn**:
A User Turn whose user-requested context is being prepared before it can be sent to the Provider, or that holds a running User Shell Call.
_Avoid_: Submitting User Turn, model-requested tool work.

**Recorded User Turn**:
A prepared User Turn that does not by itself call for a Provider Call: one holding a User Shell Call, or an Approved Plan's turn that did not reach the model, because the user stopped the build or its first call failed. A build a restart cut off is not one: it is sent again, as any message the model had not answered. The next Provider call takes one holding a User Shell Call with any Ready User Turns, in Session order, and during an Assistant Turn that one ends the turn at a tool boundary like Steering. A User Shell Call that ran to its end starts that Provider call. One the user cancelled, or a restart interrupted, starts none and goes with the next one. A User Shell Call's turn becomes a Ready User Turn, without its command running again, when a restart cut off the answer to it, when it ran to its end and ended a turn at a tool boundary, but a restart came before any call took it, or when it is all a Subagent's first Assignment has to start on. A recorded Approved Plan goes only with a call that also takes a Ready User Turn, so only the user's next message sends it, and it ends no Assistant Turn.
_Avoid_: Ready User Turn, silent turn.

**Oversized Turn**:
A turn too large to be sent to a Client in any one message. The Client holds a marker in its place, which has the turn's status when that fits and none of its content, and tells the user it is too large to show.
_Avoid_: Truncated turn, placeholder, stub.

**Ready User Turn**:
A durably prepared User Turn eligible for inclusion in the next Provider call.
_Avoid_: Pending User Turn, Submitting User Turn.

**Submitting User Turn**:
A User Turn included in a Provider call that is waiting for its first Provider Event, which word of a Provider Pause is not. One call may submit an ordered batch of Ready User Turns.
_Avoid_: Assistant turn, streaming response.

**Done User Turn**:
A User Turn that has been accepted into Provider-facing history.
_Avoid_: Completed assistant response.

**Steering**:
What reaches an active Assistant Turn from outside its own work and ends it at the first safe boundary, so the next Provider call carries it: user-authored input, accumulated in the next queued User Turn and submitted once it is Ready, or a Delegated Result.
_Avoid_: Cancel, retry, tool response.

**Send Now**:
The user's request, in a root Session, to send queued messages without waiting for a boundary: it ends the active Assistant Turn as Steering does, stopping the reply and any running tool, and the Ready User Turns are sent. It is not a Cancel: nothing returns to the Composer. It changes nothing unless an Assistant Turn is active, a User Turn is Ready and none is being prepared or sent.
_Avoid_: Cancel, interrupt, force send.

**Assistant Turn**:
A Turn that carries one or more assistant-authored Assistant Items.
_Avoid_: Response stream when the durable record matters.

**Interrupt Cause**:
Why an Assistant Turn ended Interrupted, recorded with it: `UserStop` (the user cancelled; a Session Log from before causes were recorded reads as this), `Steering` (a queued User Turn ended it, at a tool boundary or by Send Now, or a Delegated Result ended it at a tool boundary), `ProviderFailure` (the Provider Call failed after acceptance, or its response overflowed the tool call limit) or `Restart` (the Daemon stopped or restarted, or closed the root on `/clear`, with the turn open and not to be continued). Every cause but `ProviderFailure` is projected to the model as cut-off work, with the calls that may have run in part; a `ProviderFailure` projects as what the turn said and did, since the user stopped nothing. A call a restart interrupted keeps its result whatever later ends its turn.
_Avoid_: Interrupt reason, stop reason (a Provider's), interrupt status.

**Continuation**:
Whether a Session's work may continue after a stop of Miso cuts it off: allowed, counting the cut-offs in a row without progress; stopped, because the user stopped the work; given up, because it was cut off five times in a row; or without a Mode, because the Mode it ran in is gone or was never recorded. Progress is a finished Assistant Turn, a new User Turn or a new Assignment. A Subagent counts its own cut-offs, so a given up root, or one without a Mode, does not stop its Subagents, while a stopped one does. Stopped, given up and without a Mode hold the work until something lifts them: a new User Turn, a new Assignment, a message or Delegated Result being sent to the model, or the user's message or command to a Subagent, though not the user's stop of one. A message queued before the stop does not lift it by waiting: a running root still sends one the stop left queued, but after a restart it waits for a new message. Leaving Plan Mode or dismissing a plan ends the turn and not the Subagents, so it leaves no stop.
_Avoid_: Resume (opening a Session), retry, Assistant Continuation (one turn taking up its tool results).

**Assistant Item**:
One durable assistant-authored unit inside an Assistant Turn.
_Avoid_: User item, raw event.

**Summary Turn**:
The initial Turn in a compacted child Session that carries the Session Summary.
_Avoid_: Assistant turn, system turn.

**Item**:
A durable unit inside a Turn. The Prompt Projection and the UI's Session Projection each decide whether and how it appears.
_Avoid_: Event when referring to persisted content.

**Reasoning Item**:
A durable assistant Item that captures provider-native reasoning continuity data plus visible reasoning summary text. The UI may label the summary as Thinking, but the durable Agent model treats it as provider reasoning.
It is tagged with the Provider Profile that produced it. Prompt Projection replays a Reasoning Item only to that profile, so switching Provider does not send one provider's encrypted reasoning to another; an untagged item (from a Session saved before tagging) replays to any.
_Avoid_: Raw chain-of-thought, hidden chain-of-thought, raw reasoning tokens, ordinary assistant response text.

**External Activity**:
An Item that shows a tool operation reported by an external agent. The report can change as the operation progresses. The external agent owns its execution.

**Tool Item**:
A durable record of one tool interaction, including request, status, and result,
owned by the Turn that requested it. User-requested File Reference reads, Skill Invocations and User
Shell Calls belong to their User Turn; provider-requested tools belong to their Assistant Turn.
_Avoid_: Tool call event, tool result event as separate durable units, Assistant-only item.

**User Shell Call**:
A Shell Call the user ran from a Shell Draft, recorded as a Tool Item in its own User Turn, which becomes a Recorded User Turn once the call settles. It needs no approval and no Permission Rule, runs outside the Sandbox in every Sandbox Mode and every Mode, and once it ends the model answers its output, unless the user cancelled it. The model is sent only the call and its output as text, never the `!cmd` the user typed. Submitted during an Assistant Turn it closes the Steering accumulation and reaches the model at the same boundary. No fresh Provider call starts while it runs, so a prompt typed meanwhile follows its output. Cancelling it kills the command and keeps the User Turn with the partial output. It also runs inside a Native Subagent, in the Subagent's own Session and in any Mode, when the user sends one to the Subagent they view: it joins an open Assignment or opens one, which does not end while the command runs or its output is unanswered, and Main's transcript shows the command, never its output.
_Avoid_: Bash command, bang command, user-approved shell call.

**Approval Note**:
Optional text the user attaches to an approval decision: trimmed, non-empty and within the user input limit (32,000 characters), parsed once at the UI boundary. The model reads it as `denied by user: <note>` when the call is denied, or as `User note: <note>` after the output of an approved call. On a Plan Review it is optional when approving, where the model reads it after the plan, and required when revising. The Plan Review View calls it feedback on screen; the term is still Approval Note.
_Avoid_: Comment, reason, feedback.

**Approval Subject**:
The one kind of call an approval is for: a Shell Call (its command and the rules it offers), an MCP call (its server, tool and arguments) or any other call (drawn from its title and details). A request has exactly one.
_Avoid_: Approval kind, approval type.

**Approver**:
Who approved a gated call: a Permission Rule or MCP Rule (`Auto`, which cleared a call that was already waiting), the decision model (`Model`, with no note), or the user (`Manual`, with an optional Approval Note). It travels with the call from `Approved` through `Running` into its Clearance.
_Avoid_: Decision maker, actor.

**Clearance**:
How a settled Tool Item related to approval: `Ungated` (it needed none, or was settled before it was prepared), `Approved`, `Denied` (refused at its gate, by the user at its Prompt or by the decision model) or `Unanswered` (cancelled or failed while still awaiting approval, whether `Manual`, `Reviewing`, or `Escalated`). A `Denied` result needs a `Denied` clearance, and a call that never left `AwaitingApproval` can only be `Cancelled` or `Failed`.
_Avoid_: Approval status, gate result.

**Review**:
Automated judgment of a call awaiting approval, and the call's review state while awaiting approval: `Manual` (waiting on the user, never reviewed), `Reviewing` (under review, hidden from the Prompt and counted as executing), or `Escalated` (returned to the Prompt with a trimmed, bounded, non-empty reason). Approving or settling a waiting call drops its review state.
_Avoid_: Permission Rule, Approval Note.

**Ruling**:
The decision model's answer for a waiting call under Review: approve, deny with a reason, or escalate to the user with a reason. A ruling applies only while the call is still awaiting approval (first decision wins).
_Avoid_: Approval Note, Decider.

**Shell Call**:
One Provider-requested Shell Tool invocation, represented by a Tool Item and correlated by its Provider call identity. Its canonical command and resolved interpreter are fixed before approval.
_Avoid_: Shell session, background job.

**Sandbox**:
The OS-level boundary a Shell Call runs inside, which limits where it can write, blocks external network and hides credentials. Without a usable OS backend there is no Sandbox, and Shell Calls run as in `off` mode.
_Avoid_: Jail, container, Workspace Guard.

**Sandbox Mode**:
The `[sandbox] mode` setting: `on` (an allowed Shell Call runs in the Sandbox) or `off` (no Sandbox). It never decides whether a call is allowed.
_Avoid_: Mode (which selects a Mode Prompt), Auto Approval.

**Protected Path**:
A `.git`, its git directory, the git common dir, a `.miso/` or a git hooks folder, in any checkout a Sandbox may write, with any symlink they go through: read-only to a Sandboxed Shell Call, so changing it takes an Unsandboxed Request. The write and edit tools refuse those inside the Workspace Root, whatever the Sandbox.
_Avoid_: Blocked path, deny list.

**Directory Trust**:
The user's saved decision, per Workspace Root, on whether its Sandbox may write. A Trusted root gets the workspace-write Sandbox; an Untrusted or undecided one gets a read-only Sandbox with no network and only a private temp dir per call.
_Avoid_: Permission, workspace trust, allow-list.

**Trust Standing**:
What Miso knows about a Workspace Root's Directory Trust: decided, undecided or Untrustable. Only a root decided as trusted acts as trusted.
_Avoid_: Trust level, trust state.

**Untrustable**:
The Trust Standing of a Workspace Root that can never be trusted: HOME, a parent of it, `/`, or a path Miso cannot save a decision for. Miso never asks about it and ignores a saved decision.
_Avoid_: Untrusted (the user's decision), forbidden.

**Project Server**:
An MCP Server defined by a repo's `.mcp.json` and not by `miso.toml`. It starts only when a Project Server Decision approves the file.
_Avoid_: Repo plugin, workspace server.

**Project Server Decision**:
The user's saved answer, per Workspace Root, on whether its Project Servers may start, for one exact version of the file: approved or declined. It applies in the running Session: the servers start or stop between turns, in every root on that folder. A changed file counts as unanswered, so Miso asks again and starts none until then. For a root the user marked untrusted, or an Untrustable one, none ever starts and Miso does not ask. Neither Yolo Mode nor Auto Approval answers it. It is separate from Directory Trust.
_Avoid_: Directory Trust, repo trust.

**Unsandboxed Request**:
A Shell Call that asks, with a Justification, to run outside the Sandbox. It is gated like any other Shell Call, except that no Default Permission clears it.
_Avoid_: Escalation (Auto Approval's term), sandbox escape, override.

**Justification**:
The model's reason for an Unsandboxed Request: one trimmed, non-empty line of at most 500 characters, shown at the Permission Prompt and to the Decision Model.
_Avoid_: Approval Note (the user's), Review reason.

**Active Plan**:
The Markdown draft a root Session is working on, kept across turns and resumes. A new file starts only when there is no Active Plan or its file is missing. Approving it ends its active status and keeps the file.
_Avoid_: Todo List, checklist.

**Plan Review**:
A pending request for the user's decision on the displayed version of the Active Plan. Only approving the current version builds it, in the same conversation or in a clean context, with an optional Approval Note. Approving a version whose file has since changed builds nothing and asks again. Revising, which requires an Approval Note, resumes planning. Refresh reads the file again and asks about what it holds now. Dismissal ends the turn and keeps the Active Plan. None opens while the user's messages wait to go to the model: they go first.
_Avoid_: Permission Prompt, tool approval.

**Approved Plan**:
The text of the Active Plan exactly as the user approved it, with its path and any Approval Note. It is what the model is told to build, in this Session or as the first User Turn of a new one, and it stays in the Transcript.
_Avoid_: final plan, plan summary.

**Prompt**:
What is waiting on the user, read from the Session and nothing else: the Tool Items awaiting approval that are not `Reviewing` (both `Manual` and `Escalated`), asked Questionnaires or a Plan Review. A Session is prompted once its Assistant Turn is `AwaitingToolResponse` and every call in the response is prepared. What waits changes through Commands (`ToolApproval`, `QuestionResponse`, `PlanDecision`), each taking effect on its own (approving a call starts it, denying settles it), through a Permission Rule that clears a waiting call (never an Unsandboxed Request), through a Review that begins or escalates, and through an interrupt that withdraws it. Tools supply canonical arguments and approval facts; Shell Calls include the command, timeout, Workspace Root, and resolved interpreter.
_Avoid_: Approval Batch, Provider stream, permission policy.

**Permission Rule**:
A shell glob (literal words with an optional trailing `*`) that lets a Shell Call skip approval when it matches every pipeline/`;`/`&&`/`||` segment of its canonical command. Rules come from three sources combined by union with no precedence: Default Permissions, user-authored Config, and Session Rules. A call with an unparseable command, or with even one unmatched segment, still prompts (under Yolo Mode an unparseable one is refused instead). Permission Rules only reduce prompts; they are not a security boundary.
_Avoid_: Allowlist, permission policy, deny rule.

**Default Permissions**:
The built-in, fixed Permission Rules for routine read-only commands that have no flag able to run a program or write a file (ADR-0005; `git status` is the accepted exception, since git runs hooks named in the repository config).
_Avoid_: Whitelist.

**Workspace Guard**:
The lexical check that a Shell Call naming a path outside the Workspace Root always prompts (or, under Yolo Mode, is refused in every Sandbox Mode, except that a sandboxed call may name paths below `/tmp`), whichever Permission Rule matches, and offers no "don't ask again"; with Auto Approval on, a call that would prompt goes to the Decision Model instead. A program word that is a path outside the Workspace Root is not refused under Yolo Mode; it goes through the Permission Rules and may prompt. Outside Yolo Mode it applies only to gated calls, which in `on` Sandbox Mode excludes sandboxed ones. Not a Sandbox: it does not follow symlinks or inspect flag values.

**Read-only Workspace**:
An extra directory from `[permissions] read_roots` in the config. The `read` tool may open files there, and a Shell Call may name paths there only when every segment is a file-reading Default Permission. Nothing there can be written or run without a prompt (under Yolo Mode, without a refusal).

**MCP Rule**:
A `server/tool` or `server/*` pattern that lets a call to an MCP tool skip approval: the first names one tool of one server, the second every tool of it. A rule splits at the first slash, so a tool name may contain one. Like a Permission Rule it only reduces prompts and is not a security boundary, and rules from different sources combine by union.
_Avoid_: Permission Rule (the shell glob), allowlist, wildcard rule.

**MCP Server**:
An external program or endpoint that offers tools to the model, defined by one named entry in `miso.toml` or, as a Project Server, in a repo's `.mcp.json`. Its definition may name environment variables, which are read from each Session's Client Environment, never from the Daemon's. A bad definition belongs to no running server and is reported as an MCP Problem.
_Avoid_: Plugin, extension, Server (the Protocol's).

**Disabled Server**:
An MCP Server of `miso.toml` that the user turned off with `enabled = false`. It is listed but never started, in every Session of the Daemon. A Project Server cannot be one: its file is answered as a whole.
_Avoid_: Stopped server, failed server.

**Reconnect**:
The user's request to close one MCP Server and start it again with the definition the root holds. It affects that root only, and takes effect between turns.
_Avoid_: Restart (the Daemon's), retry.

**File Diff**:
What one `edit` or `write` call changed in its file, recorded with the call's result when it ran. The user sees it and the model does not. A call that failed, or that replaced text Miso could not compare, has none.
_Avoid_: Patch, git diff.

**MCP Tool**:
One tool an MCP Server offers, run as a Miso tool named `mcp__<server>__<tool>`. The model sees the cleaned name, while calls, approvals and MCP Rules use the server's own. Eligible in Plan Mode only when the server marks it read-only, a claim that never affects approval. Its description and results come from the server and are bounded before the model sees them.
_Avoid_: Plugin tool, remote tool.

**MCP Problem**:
A label and a reason for a fault that is not a server's own status, such as a bad definition or a tool of a connected MCP Server that is not offered. The label is a server, a tool or a setting, and a reason never quotes a configured value.
_Avoid_: Error, diagnostic.

**MCP Status**:
What a root shows of its MCP Servers: for each, where it is defined, whether it is connecting, connected with the tools the model is offered, failed with a reason or disabled, and whether a change waits for the running turn to end, plus the MCP Problems. The root's Agent loop starts after its servers have connected, so a prompt sent meanwhile waits and runs afterwards. A server started later, or restarted by a Reconnect, never holds up a prompt: its tools join the next turn, and a turn's tools do not change. It belongs to the root Session's loop, so a new Session keeps it, and it is never written to a Session Log. A root with no MCP Servers and no MCP Problems has none. The servers end when the loop does.
_Avoid_: Server state, health.

**Session Rules**:
The Permission Rules and MCP Rules stored on the root Session and read live by every Subagent of that Delegating Session. They are added by explicit "don't ask again" choices or `/permissions`, and the user can remove them; Config and Default Permissions are read-only. Only the root loop writes them, through Deciders that refuse a Delegated Session.
_Avoid_: Remembered approvals, per-agent rules.

**Tool Answer**:
A user-authored or tool-produced response recorded on the matching Tool Item inside the current Assistant Turn.
_Avoid_: Pending User Turn, steering input, standalone item.

**Questionnaire**:
A batch of single-choice questions requested by one Tool Item. The Tool Item never runs: it waits in the Session as `Asked` until the user's answer settles it (`Answered`) or an interrupt, new Session or the recovery of work that does not continue withdraws it (`Withdrawn`, shown to the model as interrupted). Submitted answers and optional notes become its Tool Answer in the same Assistant Turn. An invalid reply leaves it `Asked`.
_Avoid_: Prompt queue, User Turn.

**Questionnaire Dismissal**:
Declining an entire Questionnaire without submitting any of its drafts. It completes that Tool Item normally and does not interrupt other work.
_Avoid_: Turn cancellation, permission denial, skipped answer.

**Response Item**:
The final user-facing assistant content inside an Assistant Turn.
_Avoid_: Provider response.

**Awaiting Tool Response**:
An Assistant Turn state where the assistant is paused until a matching Tool Item receives its response or result.
_Avoid_: Idle, pending steering, Awaiting User Input when the response may come from a non-human tool.

**Assistant Continuation**:
Provider work that resumes an Awaiting Tool Response Assistant Turn after the matching Tool Item reaches a terminal state, without creating a new User Turn.
_Avoid_: Steering submission, new user message.

**Event**:
A live runtime signal inside the Agent (provider output, tool progress, scheduler admission) that updates the Session while work is in flight. Events do not reach the UI; it reads the Session.
_Avoid_: Durable history unit, Session Event.

**Session Event**:
A durable change to a Session: a Turn or Item upserted or removed by id, a Session-level field set, or a request rejected. It is the only way a Session changes inside the Agent, and a Session Log is a numbered sequence of them.
_Avoid_: Event (a live runtime signal), Live Delta, domain event.

**Live Delta**:
A streaming change to a Live Session (an Assistant Turn started, response or reasoning text appended, tool progress) that is published but never logged.
_Avoid_: Session Event, Event.

**Live Change**:
A change to a Session's live state (mode, config, error, preparation failures, Turn Output, MCP Status, Provider Pause, a child started, again for each later Assignment, or ended), emitted and applied like a Live Delta and never logged. A child's end is a Live Change of its parent, distinct from a feed closing.
_Avoid_: Session Event, Live Delta.

**Feed**:
What a Live Session sends to those following it, until it ends or closes its log: the lines it writes, its Live Deltas and its Live Changes, after a snapshot or the lines they missed. A follower that falls too far behind is told it lagged and starts again from a snapshot.
_Avoid_: Subscription, stream (a provider's).

**Snapshot**:
A Session as of its last written line, which a follower starts from before the Feed's next updates; on the Protocol it also carries the live state as Live Changes and a list of its Subagents, without their Sessions: a Client asks for the Snapshot of each one by itself.
_Avoid_: dump, copy.

**Replica**:
A follower's copy of a Session, built from a Snapshot and folded from the Session Updates of its Feed.
_Avoid_: mirror, cache.

**Follower**:
Whatever attaches to a Feed and folds it into a Replica, such as a Client.

**Config Owner**:
The Host's single holder of the published config, replaced by a save from any root Session.
_Avoid_: Config cache, per-Session config.

**Decider**:
A side-effect-free function (no IO, no mutation) that checks a change against the Session's invariants and returns the Session Events for it, or a rejection. It may mint ids and timestamps, which travel in the events, so replay stays deterministic.
_Avoid_: Mutator, handler, reducer.

**Agent Command**:
What an Agent loop is sent: a request (a Request Id, the target Session and an Action), a message for a Subagent (see Message Delivery), or the in-process shutdown, which ends an open Assistant Turn (except a Subagent's that is waiting for the user, which stays open) and, when `/clear` left the root with no Client, also stops its work for good. Only a request gets a Reply.
_Avoid_: UI-only command.

**Action**:
What a request asks of its target Session, such as submitting Composer text, cancelling a turn, deciding an approval or saving a setting (`SetSetting`). An Action never holds another request or a shutdown.
_Avoid_: Session command, nested command.

**Request Id**:
A Client-generated id on every request, kept with its effect in the Session Log, so a retry gets the original reply instead of acting twice.
_Avoid_: Idempotency key, command id.

**Reply**:
The Agent's one answer to a request: Accepted (it took effect, and may carry an Outcome), Rejected with a Rejection (it changed nothing), or Failed (it took effect but could not be saved, or it was not done and the reason says why). A retry with the same Request Id gets the same Reply.
_Avoid_: response, ack.

**Outcome**:
What an accepted request became, for the Client that sent it: a submission's User Turn, a New Session (from the Daemon, naming the root opened for the caller), exit, the provider list or Config Panel, or the User Turns a Cancel restored.
_Avoid_: result.

**Rejection**:
Why a request changed nothing, such as not idle, turn moved, not waiting or unknown session. It is kept with the request in the Session Log.
_Avoid_: refusal error.

**Composer Submission**:
One exact raw Composer text value with a correlation ID. The Agent resolves it once into ordinary user input, an explicit Skill request, or a built-in it acts on (`/model`, `/config`, `/clear`, `/quit`). Only the first two create a User Turn. The pure-UI built-ins (`/help`, `/theme`, `/mode`, `/plan`, `/agents`, `/usage`, `/context`, `/permissions`, `/auto`, `/mcp`, `/reload`, `/restart` and `/exit` on the daemon build, a bare `/`) resolve in the Client and are not submitted. `/plan <task>` also switches to Plan Mode, then submits the task alone as ordinary input; a task that is itself a built-in is refused.
_Avoid_: Enqueue, prepared message, UI-parsed command.

## Operational Rules

- Subagents inherit a launch-time settings snapshot and constrained tools, with fresh context and an assignment from the Delegating Session. They share tool admission with the root but cannot delegate or use the interactive `question` tool. The exception is Session Rules: a Subagent reads its Delegating Session's Session Rules live, so a rule added or removed applies to its next Shell Call or MCP call. It also gets the root's MCP Tools.
- A child's Session Log is written before the Delegating Session receives its receipt, so a root never holds a child id with no stored Session behind it. A Subagent's identity and Assignment number deduplicate delivery of a Delegated Result Turn into the Delegating Session; attribution remains distinct from human Steering and System Context.
- Completion means normal execution termination, not assignment success. Failure, cancellation, and interruption retain incomplete response text when available.
- A Delegated Result that arrives while an Assistant Turn is active ends it at the first tool boundary, and the next Provider call takes every result then waiting, with any Ready User Turns. A streaming reply, a running tool and an open approval or question are never cut off for it. Completed, failed and interrupted results also wake an idle root unless it is held; a cancelled one never does, and goes with the next call that starts. A User Stop suppresses automatic continuation, including queued results, until explicit user input. A result keeps its place: it moves only behind an Assistant Turn that never saw it. A queued User Turn keeps its place the same way: a reply stands above every one its call did not take. So a result behind a message that still loads waits for it, and one call takes both. A Provider Pause is waited out inside the call. Any other failure before the first Event retains pending delivery and is not sent again automatically. After a restart a result still waiting goes with the next call, and one that was being sent is sent again.
- Recovery reconciles child results and settles the Assignments that do not continue: `Cancelled` when main or the Subagent was stopped, `Interrupted` when the Subagent gave up or its log holds no Mode, and, when it has nothing left to send (no open turn, unsent or loading message, unanswered send or finished `!` command waiting for a call, and not a first Assignment with no Assistant Turn yet), `Completed` if its last answer finished and every message is answered, otherwise `Interrupted`. The last covers a `!` command a restart interrupted and a turn a provider failure ended. A stop of a Subagent (the user's Cancel, `/clear` or the model's) is logged in the Subagent's own Session before anything of it ends. Shutdown drains outgoing children; late outcomes retain their original Delegating Session. `/clear` (New Session) leaves the Session as it is: the Daemon opens a fresh root for the Client, and if no other Client holds the old one, stops its work and shuts it down.
- A root that no Client holds closes once nothing in it is executing. That close is unattended and is not a stop: a turn parked on an approval, a question or a Plan Review stays open, no ending is logged, and opening the Session asks again without counting a cut-off. A call under Review is executing, so it keeps the root live. A Daemon stop with a Client attached leaves a parked root the same way. A parked Subagent does not keep its root live, and the close leaves its turn and Assignment open in the same way. It also leaves open a Subagent that is still starting again after a restart. A Subagent that is running when its root closes settles cancelled, with no stop logged.
- A Session owns its current Checklist. The `todo` tool replaces the whole list;
  the Agent records the accepted replacement with the successful Tool result in
  one Session update. Failed, cancelled, and interrupted outcomes preserve the list.
- A completed todo result awaiting settlement survives interruption and commits
  to its originating Session. Provider context carries the authoritative current
  Checklist separately from durable Turn history.

- The Command Picker submits a built-in immediately (the draft the user already had is neither sent nor cleared) and otherwise only edits the Composer draft; a later Composer Enter sends a Composer Submission. The UI retains and locks the submitted text until the Agent answers that submission: acceptance clears it (ordinary input is accepted once it is enqueued in the live Session; a built-in is accepted after it ran, and the UI then opens the requested picker or exits; `/quit` is accepted as soon as it is recognised: the UI then exits and gives up its hold, and the root's work goes on; built-ins take no arguments, except `/plan <task>`, and a trailing argument to one the Agent acts on fails the submission), and a rejection preserves the text and unlocks editing; a submission taken but not saved (`Failed`) clears it like an acceptance and shows why. Results for other submission IDs change nothing. Appending a recognized reference to an open Ready turn atomically updates the new text and Materializing status before acknowledgment.
- Only a `Ready User Turn` or a `Recorded User Turn` holding a User Shell Call is actionable Steering: either ends an Assistant Turn at a tool boundary, and Send Now ends one at once when a turn is Ready. `Pending` and `Materializing` turns do not interrupt Assistant work.
- Startup prepares recovered `Pending User Turn`s. These never-submitted turns remain open for accumulation while preparation runs; recovered Ready snapshots remain closed to new input.
- A Provider call may select an ordered batch of `Ready User Turn`s and `Recorded User Turn`s; a Recorded one opens a call only when it holds a User Shell Call that ran to its end, and a Recorded Approved Plan is selected only beside a Ready one. The selected turns become `Submitting` together, then become `Done` together when the first Provider Event arrives.
- If a Provider call fails before its first Event, every selected `Submitting User Turn` returns to `Ready` (`Recorded` when it holds a User Shell Call or an Approved Plan) without merging with later Turns. A Cancel before the first Event does not: it removes every `Submitting User Turn` and every `Ready User Turn` queued behind it, and a Materializing one stopped with them, and records each as a Pending Restoration in Session order in one Session update, so none is sent with the next message. A turn holding a User Shell Call or an Approved Plan is never restored: it becomes or stays `Recorded`. A root's Cancel also does this when the unanswered call was delivering Delegated Results, with or without a User Turn: each result stays to be delivered, and nothing is sent until explicit user input. In a Subagent such a Cancel removes nothing: its messages stay queued for its next Assignment. A Cancel after the first Event, or one during an Assistant Continuation, still sends queued Ready turns.
- User-requested File Reference reads may run while Assistant work is active. They have priority over queued Provider-requested tools but never preempt running work or a mutation commit.
- User-requested Tool Items have no Provider Item identity because the Provider did not originate them. Their persisted Call identity correlates native call/output projection.
- After an accepted Provider stream fails or ends unexpectedly, cancel only Provider tool work, drain committing mutations, and interrupt the previous Assistant Turn (Interrupt Cause `ProviderFailure`). User-requested reads continue; the next durably Ready batch submits automatically. A Provider Pause is waited out inside the call. Any other failure before the first Event retains Ready snapshots and is not sent again automatically.
- Rejection, cancellation, and activation recovery of Materializing turns atomically remove the affected User Turn and enqueue a Pending Restoration, except a turn holding a User Shell Call or an Approved Plan: it becomes a `Recorded User Turn`, never restored, and a shell call still open is settled (Interrupted on activation recovery). A stop or a restart leaves a Subagent's loading turn Materializing; its next loop loads and sends it, in the open Assignment after a restart and in the next one after a stop. Publish the cleaned Session together with the ordered session-scoped restoration batch. Remove restorations only after UI insertion acknowledgment; delayed acknowledgments update their originating Session. A root's Materializing recovery never rereads files automatically.
- Each new User Turn reads its files and stores full bounded snapshots with whole-source hashes. Prompt Projection omits a user-owned native pair only if the latest included snapshot for its normalized path matches hash, read options, and output. A → B → A emits all versions; distinct paths and Sessions remain separate. Provider write/edit activity invalidates affected paths, or all paths for an unknown target. Legacy unhashed snapshots emit normally. Replay requires no filesystem access.
- A root Session whose work a restart cut off continues it when its loop starts. A message the model had not answered is sent again, and so is a Delegated Result; a `Pending User Turn` is prepared and sent, and a `Materializing` one returns to the Composer. An open Assistant Turn stays open: a `read` or `skill` call reruns, any other running call becomes `Interrupted` and is not repeated (it records that a restart interrupted it, the model is told it may have partially run, and queued messages or waiting results then join at that tool boundary), calls of an unfinished response that had not started become `Cancelled`, and every other call not yet settled passes the registry, argument checks and Execution Gate again, failing if it is now unknown or invalid. Questions and plan reviews already asked stay open, except a plan review whose response had not ended while a message waits: none opens, and the message goes first. The work continues in the Mode the Session recorded; if that Mode no longer exists, or the Session recorded none, the root's work ends `Interrupted` (`Restart`), nothing is sent again, results on their way to it wait again, the Session is left without a Mode, its Subagents go on and the root starts in the Saved Default, with an error when a turn or message of its own was ended. A stop the user asked for is finished instead (`UserStop`), and work cut off five times in a row ends `Interrupted` (`Restart`); either way a queued message is then held until a new one. Terminal items retain their common result.
- A Native Subagent's open Assignment keeps its number and continues when its root is opened, by the same rules as a root's turn, each in the Mode its own log holds (the one its Assignment started in), with the Model and reasoning effort it was launched with. All of them continue, even above the limit. One whose definition, Mode or provider is gone settles `Interrupted` with its partial response. A result of a continued Subagent does not wake a held root; it waits for the next message, or until the user messages a Subagent.
- Approval-required calls move from `AwaitingApproval` through `Approved` authority recorded in the Session before they run. Recovery never restores execution authority. `Approved` and `Running` carry who approved the call (`Approver`: `Auto` when a permission rule or MCP Rule cleared a call that was already waiting, `Manual` with the user's optional note; a call a rule permits before it is prepared never waits and runs `Ungated`); the approval travels into `Settled` as a `Clearance` (`Ungated`, `Approved`, `Denied`, `Unanswered`). A denial is accepted only from `AwaitingApproval`; a denial that arrives after the call was approved is refused. The model sees a denial as `denied by user: <note>` and an approved call's note as `User note: <note>` after its output.
- An approval decision or a question's answer commits to the live Session and is released to the scheduler at once; its events are committed to the Session Log, which a writer thread appends in the background, and the decision never waits for it. A failed log write is reported once as an error; the change stays in memory and the Session continues unsaved, and until it is reopened only `read`, `skill` and `!` commands still run. A manual decision for a call that is not waiting is refused with `DecisionRejected`; a decision made by a Permission Rule is never refused.
- A `question` call is a different kind of Tool Item (`ToolLifecycle::Question`): a valid completed call is recorded `Asked` and never admitted to the scheduler, so a waiting question holds no tool capacity. An invalid call settles `Failed` like any executable call.
- Deciders refuse invalid states rather than relying on callers: a second `Pending User Turn`, a second active Assistant Turn, a Provider `call_id` already used anywhere in the Session, and an invalid Checklist are all rejected, and finalizing or interrupting an Assistant Turn settles its open Tool Items. A Session is validated once per Decider result while live, and once after every Session Event is folded when its Session Log is replayed.
- Open Provider Tool Items are valid only inside an active Assistant Turn. Approval states require stored approval facts, regardless of tool name.
- Tool execution uses one registry, gate, and terminal result. Calls without approval requirements, including Shell Calls permitted by a Permission Rule and MCP calls permitted by an MCP Rule, can run during Provider streaming and while other calls await approval. The scheduler admits ready calls under the shared `concurrent_tools` limit; approval waits reserve neither capacity nor mutation targets. Same-target mutations never overlap, but Provider order is not an execution dependency.
- Both File Reference and model-requested reads use the registered reader and gate. File References retain User Turn ownership and priority, and are never prompted.
- A Session is stored as its Session Log. Opening a `miso-session-v4` or `miso-session-v5` file imports it into a new Session Log and removes the file, so older Miso builds can no longer open it. Files older than v4 are never migrated, rewritten, or deleted (pre-v1, deliberate break, precedent dd88d8d). `--continue` skips root files with a missing/unsupported format (warning) and resumes the newest readable; if none, it reports N older-miso sessions unsupported. `--resume <id>` on one fails with a clear error. Child files with an unsupported format, and unreadable child Session Logs, are skipped with a warning; `--continue` also skips an unreadable root Session Log or record with a warning. Valid tool results remain usable without a registered implementation.
- A Session's `kind` (Root | Delegated) is required, so a child Session cannot load as a root.
- Every request gets one reply, even one that changes nothing: accepted, rejected, or failed when its Session Events could not be appended to the Session Log or when it was not done, with the reason. A retry with a known Request Id gets the original reply and changes nothing (after a restart it gets the original seqs without the outcome, and once the Session Log it was written to is deleted, the outcome without seqs); after a restart this holds only when the request's effect reached the Session Log (a request that wrote no line, or ended Failed, is answered only by the live process).
- The UI sees only the Replica folded from the Feed, so a version it skips loses nothing; a one-off outcome arrives once, as its request's Reply.
- Logging is best effort: the log writer never delays a provider call or a decision, while a child's `Created` line and shutdown wait for it to sync. A model's tool call that a restart would not rerun waits until its start is saved, and fails without running when that cannot be written; a `!` command does not wait. The user's stop (a Cancel, or `/clear` on a root no other Client holds) is saved before any tool is ended or Subagent cancelled, so a restart meanwhile does not continue the work; leaving Plan Mode or dismissing a plan saves it the same way and lifts it once the turn has ended; a failed save does not hold the stop back, and a shutdown of the Daemon is not a stop. A root Session with no turns has no Session Log; an existing log is kept to hold Pending Restorations until the UI acknowledges them, then it is deleted. ADR-0011 records the limits.

Skill body deduplication belongs to Prompt Projection: compare the latest successful
body hash for each name and canonical directory across both invocation origins.
Unchanged bodies become references with current arguments; changed bodies remain
complete. Stored results are never shortened, and replay requires no installed
skill.

## Diagram

### User Turn Sequence

```mermaid
sequenceDiagram
    participant User
    participant UI
    participant Agent
    participant Session
    participant Provider
    participant SessionStore

    User->>UI: submit first user item
    UI->>Agent: Agent Command
    Agent->>Session: append Pending User Turn
    Agent-->>UI: reply carrying the submission outcome
    Agent->>Session: materialize user-requested context
    Agent->>Session: mark User Turn ready
    Agent->>Provider: submit Ready User Turn batch
    Provider-->>Agent: first Provider Event
    Agent->>Session: mark User Turn done
    Agent->>Session: start Assistant Turn
    User->>UI: submit steering input
    UI->>Agent: Agent Command
    Agent->>Session: create or append Pending User Turn
    Provider-->>Agent: more Provider Events
    Agent->>Session: update Assistant Items
    Session-->>SessionStore: Session Events appended to the Session Log
    Session-->>UI: Feed Session Updates, folded into the Replica
    UI-->>User: render updated session
```

### Steering Boundary

```mermaid
flowchart TD
    ActiveAssistant[Active Assistant Turn] --> PendingTurn[Pending User Turn]
    PendingTurn --> Materializing[Materializing User Turn]
    Materializing --> ReadyTurn[Ready User Turn]
    ReadyTurn --> SafeBoundary{First safe boundary?}
    SafeBoundary -->|assistant terminal| SubmitReady[Submit Ready User Turn batch]
    SafeBoundary -->|cancel after the first Event| SubmitReady
    SafeBoundary -->|cancel before the first Event, root| Restored[Pending Restorations]
    SafeBoundary -->|tool reaches terminal with ready steering| InterruptOld[Interrupt previous Assistant Turn]
    DelegatedResult[Delegated Result] --> SafeBoundary
    InterruptOld --> SubmitReady
```

## Example Dialogue

Developer: "Does the UI own the conversation?"

Domain expert: "No. The `Agent` owns the `Session`. The UI renders a `Session Projection`."

Developer: "When the model streams output, do we persist every event forever?"

Domain expert: "No. `Event`s update durable `Assistant Item`s inside an `Assistant Turn`. The resumed Session should render Items, not replay raw runtime signals."

Developer: "What gets stored on disk?"

Domain expert: "A `Session Log` in the `Session Store`: the `Session Event`s of one durable `Session`, appended as each change settles. Streamed text is a `Live Delta` and is not stored until its Item settles."

Developer: "If the user submits another message while the assistant is still streaming, is that message outside the session until the next call starts?"

Domain expert: "No. After acceptance, the submitted content becomes or extends the `Pending User Turn`. User-requested context is materialized while current work continues, and only the resulting `Ready User Turn` is actionable Steering."

Developer: "If a User Turn references a file, does the read belong to a synthetic Assistant Turn?"

Domain expert: "No. The user requested that context, so the completed `Tool Item` belongs to the User Turn. The UI may hide it while the Provider projection includes its native call and output."

Developer: "If the assistant is waiting for a tool response and the user answers, does that start a new User Turn?"

Domain expert: "No. The tool answer is recorded on the matching `Tool Item` in the current `Assistant Turn`. If steering input is pending, the assistant turn is then interrupted and the `Pending User Turn` is submitted next. Otherwise the `Agent` starts an `Assistant Continuation` for the same `Assistant Turn`."

