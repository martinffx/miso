# Provider Pause

Tracked in miso-8bvl.

## Problem

- One 429 ends a turn. On 2026-12-30 main started four Subagents together; three failed on a 429 and
  their rows said only "failed".
- Anyone who runs several Agent loops on one provider hits this. Today they resend by hand.
- `miso.log` holds 13 of these 429s. All are from `opencode-go` (Chat Completions) and one model, and
  all carry `retry-after`: 1-2s, or 44-49s. Each points at a whole minute, so every waiting call
  becomes free at the same moment. The log holds no other HTTP failure status.
- A refusal for load is transient. The provider should slow down and the Agent loops keep going.

## Scope

- **In scope:** waiting out a 429, 503 or 529 that arrives before the first Provider Event, for main,
  Subagents and Auto Approval reviews, on the Responses, Chat Completions and Decisions Endpoints;
  showing the wait; showing why a Subagent failed.
- **Out of scope:**
  - A refusal inside a stream that has started: not safe to replay.
  - `claude-agent`: Claude Code already retries (`api_retry`).
  - Provider-wide pauses, a slow-down period after a pause, and a configured call rate.
  - Moving a waiting call to another model, or adding a new message to it.

## Terminology

**Provider Pause** (new, `crates/provider/CONTEXT.md`): the time a Provider holds back every call to
one model after it was refused for load. _Avoid_: retry loop, cooldown, throttle.

A *refusal* below means an HTTP 429, 503 or 529 reply.

A 429 for a used-up quota, a billing limit or inactive billing is not a refusal, as waiting does not
help. It is one whose `error.code` or `error.type` is `insufficient_quota`,
`credit_balance_exhausted`, `organization_usage_limit_exceeded`,
`organization_spend_limit_exceeded`, `project_spend_limit_exceeded`,
`api_key_spend_limit_exceeded`, `spend_limit_reached`, `usage_limit_reached`, `usage_not_included`
or `billing_not_active`. It fails at once with the provider's own text, with or without
`retry-after`.

## User Stories

**US-1: Keep going (must).** As a user, I want a refused call to wait and go again, so that a
transient limit does not end my turn or kill a Subagent.
- Given a refusal with `retry-after`, the call waits at least that long and is sent again.
- Given a refusal without it, the wait is 1s, then 2s, 4s and so on up to 60s.
- Given repeated refusals, the call keeps waiting until it is accepted or cancelled.
- Given a single `retry-after` over 5 minutes, the call fails at once and says why, and holds no
  other call back.

**US-2: Slow down together (must).** As a user running several agents, I want them to share what one
of them learns, so that they do not each hit the limit.
- Given a refusal on a model, every loop's next call to that model waits, including calls not yet sent.
- Given a pause on one model, calls to other models on that provider are sent as usual.
- Given several calls waiting on one pause, they go again at different moments.

**US-3: See and stop the wait (must).** As a user, I want to see that Miso is waiting and be able to
stop it.
- While a call waits, the Activity Row, or the Subagent's row, reads
  `rate limited · retrying in 12s`, or `provider overloaded · retrying in 4s` for a 503 or 529.
- On main, Esc, or Ctrl-C once the draft is empty, ends the wait at once; before the turn has any
  reply it restores unsent messages, as a Cancel does today. In a Subagent's view, Ctrl-C once the
  draft is empty ends it and Esc returns to main. A root's Cancel while the unanswered call delivers
  Delegated Results also restores queued messages, keeps each result to be delivered and sends
  nothing until the user's next input.
- A Client that attaches during the wait sees it.
- `miso -p` prints the same line to stderr once per wait, for main and for each Subagent; a pause
  that grows longer is a new wait. Stdout holds only the answer.

**US-4: Reviews wait too (must).** As a user of Auto Approval, I want a refused review to wait rather
than stop unattended work.
- Given a refused review, it waits and goes again; the 30s timeout covers each attempt, not the wait.
  The endpoint lookup has its own 30s; each Decisions request is timed by the provider.
- Turning Auto Approval off during the wait brings up the Permission Prompt at once.

**US-5: See why a Subagent failed (should).**
- A failed Subagent's row and result line read `failed · <reason>`, where the reason is the error's
  first line that says something. When there is no room, the reason is cut and "failed" stays. A cut
  reason is drawn only if at least 8 cells fit, otherwise the line reads `failed`.

## Constraints

- The Agent reaches models only through `trait Provider`; the UI never imports providers (ADR-0008).
- Provider calls are stateless, so a call can be sent again unchanged (ADR-0010).
- The Protocol is a tolerant reader: an older Client must still read a Snapshot (ADR-0015).
- Files stay under 1000 lines (ADR-0003).

## Context

| Concern | Existing solution | Decision | Current requirement |
|---|---|---|---|
| One instance per provider | `ProviderPool` (`crates/daemon/server/src/factory.rs`) gives every Session, Subagent and review the same `Arc` | reuse | Loops share a pause (US-2) |
| Sending a call again | none; the only repeat is one OAuth refresh on a 401 (`crates/provider/http/src/openai.rs`) | new: `Paced` | US-1 |
| `retry-after` | logged only (`crates/provider/http/src/http_errors.rs`) | modify: parse it into a `Refusal` on `ProviderError::Api` | US-1 |
| A refused call in the loop | arrives as an open stream holding one `Error` | reuse | A wait is a stream that has not produced yet |
| Cancel before the first event | drops the stream and restores the messages (`agent_loop/work.rs`, `StopPoint::Cancel`) | modify: a root's Cancel also does this for an unanswered Delegated Result delivery | US-3 |
| Review timeout | 30s around the whole review (`crates/agent/tools/src/auto_approval/reviews.rs`) | modify: per attempt | US-4 |
| Live-only state for the UI | `LiveChange` and `LiveState` (`crates/core/src/types/live.rs`); `Snapshot::mcp` as the compatible-field pattern | modify | US-3 |
| Failure reason | `RunOutcome::Failed.error` is stored; `OutcomeKind` drops it | modify | US-5 |

Unchanged behaviour during a wait: a new message queues behind the waiting call; `/model` on the same
provider applies from the next call and another provider is refused until the call ends. Before the
turn has any reply, Esc returns the messages, so the user can switch and resend. In a continuation it
interrupts the turn and the queued messages are sent, as any Cancel does.

## Architecture

**`Paced<P: Provider>`** (new, `crates/provider/http/src/paced.rs`) implements `Provider` around an
HTTP provider and owns the whole rule. Callers keep calling `Provider::stream` and `decide`.

- It holds `Arc<P>` and one pause per model name: when it ends, its length, its reason, the current
  step and a generation number.
- **Pause length** is the longer of `retry-after` and the step (1s doubling to 60s). Each waiting call
  adds its own random jitter: up to 25% of the pause, or up to 1s if that is longer. A later refusal
  can extend the pause and change its reason, never shorten it. `retry_at` is the wall-clock time this
  call is sent, jitter included, rounded up to a whole second so a countdown from a whole-second clock
  reads the same.
- **Step:** calls refused in the same generation raise it once. An accepted call resets it.
- **`stream`** with no pause awaits the first attempt as today, so the loop's `Starting` phase is
  unchanged. If the first event is a refusal, or a pause is on, the stream yields
  `ProviderEvent::Paused(ProviderPause { reason, retry_at })`, sleeps, checks the pause again and
  calls again. Dropping the stream cancels it.
- **`decide`** uses the same pauses and reports nothing while it waits. `model_endpoint`,
  `end_session` and `unavailable` pass through.
- It recognises a refusal by the `Refusal` on the error, which only a non-success HTTP reply gets. An
  error event inside a 200 response has none, so it is never sent again.

| Module | What it gains |
|---|---|
| `crates/daemon/server/src/factory.rs` | `ActiveProvider::{OpenAi, OpenRouter, Configured}` hold a `Paced<_>`; `ClaudeAgent` does not |
| `crates/core/src/provider/types.rs` | `Refusal` (a `PauseReason` and an optional `retry_after`) on `ProviderError::Api`; `ProviderPause` (reason and `retry_at`), its user text, and `ProviderEvent::Paused(ProviderPause)` |
| `crates/provider/http/src/http_errors.rs` | Parses `retry-after` once, as seconds or an HTTP date, and tells a refusal from a used-up quota |
| `crates/provider/http/src/openrouter/decisions.rs` | The 30s timeout on each Decisions request |
| `crates/agent/loop/src/agent_loop/provider_call.rs` | `Paused` publishes the wait and is not a first event, so messages stay `Submitting`; any other event clears it |
| `crates/agent/loop/src/agent_loop.rs` | Clears the wait at the loop top when no call is open, which covers a Cancel |
| `crates/agent/tools/src/auto_approval/reviews.rs` | Restarts the 30s after each wait; no longer times `decide` from outside |
| `crates/daemon/print/src/activity.rs` | One stderr line per wait |
| `crates/ui/views/src/{activity,agent_rows}.rs`, `crates/ui/components/src/{activity,agent_rows,agent_header}.rs` | The countdown, from the UI Store clock; the first line of the failure reason |
| `crates/core/src/types/live.rs` | `LiveChange::ProviderPause` and `LiveState::provider_pause`, cleared when a child fails |
| `crates/agent/loop/src/agent_loop/work.rs` | The Cancel of an unanswered delivery |
| `crates/agent/session/src/live_session/attach.rs` | `Attachment` holds the pause as of the subscription |
| `crates/daemon/server/src/server/follow.rs` | Sends that pause after a joined Subagent's caught-up lines |
| `crates/daemon/client/src/{protocol,follow/replicas.rs}`, `crates/ui/store/src/agent/remote{.rs,/children.rs}` | The Snapshot field, applied as a Live Change |
| `crates/ui/views/src/interrupt.rs` | Esc and Ctrl-C treat a call held by a Provider Pause as active work, a delivery that woke an idle main included |

`crates/provider/http` needs `chrono` as a normal dependency and `fastrand`, which is already in the
lockfile.

`crates/agent/CONTEXT.md`'s two "without an automatic retry loop" rules now say a Provider Pause is
waited out inside the call; any other failure before the first event behaves as before.

**Test seams:** `Paced` through `trait Provider` with a fake provider, tokio's paused clock and fixed
jitter; the HTTP clients with wiremock; the Agent through the loop harness; the UI through frames.

## API Design

No request changes. Additions to the Protocol:

- `LiveChange::ProviderPause(Option<ProviderPause>)`; `None` clears it. An older Client ignores it.
- An optional `provider_pause` field on `Snapshot` and `ChildSnapshot`, as `mcp` has, left out when
  there is none. It is not an entry in `live`, so an older Client can still attach.

When the Server joins a running Subagent's feed it sends the pause still on as a `Live` update; other
earlier Live Changes are still not replayed.

The `MIN_SUPPORTED` note in `crates/daemon/client/src/protocol.rs` lists both. The `Refusal` on
`ProviderError::Api` is not serialised, so it adds nothing to the Protocol.

## Data Model

No Session Log change. The wait is live state only. Pauses live in memory in the provider instance.

## Trade-offs

- **In the provider, not the Agent loop.** The loop would need a second copy for reviews, and each loop
  would find the limit for itself.
- **Per model, not per provider.** If a limit covers the account, each model learns it from its own
  refusal. The log cannot show which applies, as it holds one model.
- **No overall limit.** Unattended work survives a long run of refusals. A provider that is down for
  hours keeps the turn waiting until it is cancelled.
- **React only.** After a pause, calls run at full speed and may be refused again. The log shows no
  single call rate to aim for.

Known limitations:
- `/reload` with a changed provider definition forgets its pauses; the next refusal sets one again.
  A call already waiting keeps the provider it started with.
- A 429 or 503 that waiting cannot clear, but whose reply has neither a quota code nor a `retry-after`
  over 5 minutes, waits until it is cancelled: a request larger than the whole token limit, a used-up
  daily allowance, or OpenRouter's 503 when no provider meets the routing requirements. Only its
  message text tells it from load.
- An error still on show hides the wait in the Activity Row, as it hides a working turn, until the
  next submission.
- A waiting review still reads `reviewing…`, with no countdown.
- `miso acp` shows nothing while it waits.
- A refused endpoint lookup of a Decisions Model is not waited out; the review escalates (ADR-0016).
- A message sent during a wait is recorded ahead of the reply it waited for, as is any message sent
  before a reply begins (miso-gcx3). A wait makes this more likely.

## Verification

- **`Paced`:** waits for `retry-after`; backs off without it; the step grows, caps and resets; 429, 503
  and 529 all pause; still waiting after many refusals; a `retry-after` over 5 minutes fails at once;
  callers on one model share a pause and a new call is not sent during it, while a call to another
  model is; dropping the stream sends nothing more; no repeat for other statuses or after the first
  event.
- **HTTP:** a 429 then a 200 succeeds on Responses, Chat Completions and Decisions.
- **Loop:** a turn and a Subagent survive a 429; Cancel restores the message and clears the wait; a
  review outlasts a wait longer than 30s; a message sent during the wait is not added to the waiting
  call and is sent after the reply; a Cancel of a delivery starts nothing.
- **`miso -p`:** one stderr line per wait; stdout holds only the answer.
- **Daemon:** a follower sees a pause a Subagent began before it was joined.
- **UI:** frames for the countdown, the failed row and a narrow row; a Client that attaches mid-wait.
- **End to end:** a `[providers.<name>]` entry on a local server that answers 429 with `retry-after: 5`
  twice, then streams. Four Subagents wait, go again at different moments and finish; Esc stops a wait
  at once.

## Open Questions

None.
