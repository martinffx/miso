# Session View removal: test every layer on the real path

## Problem
- The daemon is the only production path. `miso`, `--continue` and `--resume` run as a Client (`main.rs` `run_client`), and `miso daemon` runs the Agent (`run_daemon`).
- The in-process seam survives anyway: `LiveSession` publishes every Session over a `watch` channel to a `SessionView`, and the UI's `AgentStore` has a `Transport::InProcess` that reads it.
- Production never reads that seam for a Client. Clients follow the Feed (`FeedHandle` → Session Updates → protocol `Update`s → `Remote`'s fold).
- About 216 `LoopHarness` tests, 127 `tests/agent_loop` tests and about 260 UI test sites still observe through it.
- They can pass while the real path is broken. `Remote` really behaves differently:
  - it hides Pending Restorations that weren't in the first Snapshot;
  - stored settings overwrite `settings()`;
  - replies land only on `drain_inbound`;
  - the root reopens on `/new`.
- Who is affected: Miso maintainers, whose tests don't pin the behaviour Clients get.

## Scope
- **In scope:**
  - Delete `SessionView`, the `published` watch sender and `LiveSession::closed()`.
  - Child Sessions reach the root through their Feed.
  - One Replica fold.
  - Loop and `LiveSession` tests observe the Feed.
  - `tests/agent_loop` moves in-crate.
  - UI tests run against `Remote` over a faked daemon connection.
  - Delete `Transport::InProcess` and the local git-probe and file-scan fallbacks.
  - Update the ADRs and glossaries.
- **Out of scope:**
  - Removing the `daemon` Cargo feature and `MisoApp`/`run_app`. That's piece 1, which lands first.
  - Protocol changes.
  - The ACP client (`miso acp`).
  - Slimming the root's child copies.
  - New system-level (`tests/daemon.rs`) coverage.

## User Stories
- **US-1 (must):** As a maintainer, I want UI tests to drive `AgentStore` through `Remote`, so that a passing UI test means a real Client behaves that way.
  - Given a UI test, when it publishes a Session, then the change reaches the store only as protocol `Update`s that `Remote` folds.
  - Given `grep -rn 'Transport::InProcess\|SessionView' src`, then nothing is found.
- **US-2 (must):** As a maintainer, I want agent-loop tests to observe the loop's real output, so that they pin what the daemon serves.
  - Given a loop test, when it waits for a state, then it waits on a Replica folded from the loop's Feed.
  - Given `tests/agent_loop/`, then it no longer exists; its tests live in-crate beside `LoopHarness`.
- **US-3 (must):** As a Client, I want the root's view of its children to match what I'm served, so that close, announce and snapshot decisions agree with what I see.
  - Given a running child, when it publishes, then the root's child copy is folded from the child's Feed.
  - Given a child whose request holds commits, when the root evaluates `RootClose`, then it does not close early. A test pins this.
- **US-4 (must):** As a maintainer, I want one fold from Session Updates to a Session, so that the Client, the coordinator and the tests can't disagree.
- **US-5 (must):** No behaviour change for Clients. The existing `daemon/server/tests.rs` and `tests/daemon.rs` stay green unchanged. (Corrected 2026-12-12: they stay unedited; the SetModel regression test lives in `server/tests/following.rs`.)

## Constraints
- **ADR-0003:**
  - Test each layer through its public API and fake only what sits below it.
  - No `#[doc(hidden)] pub` or `cfg(test)`-only widening.
  - No `#[ignore]`.
  - Files under 1000 lines.
- **The real path is truth.** A migrated test that assumed in-process semantics is fixed. A real bug it exposes is fixed in the same change.
- **Every batch green** under `make lint && make test`.
- **The glossary changes in the same change** as the code.

## Context

### Test layers

| Layer | In → out | Fakes | Tests |
|---|---|---|---|
| System | protocol over a Unix socket | provider at HTTP | `tests/daemon.rs` (9) |
| Daemon `Server` | `Request` → `Reply`/`Update` | scripted provider | `src/daemon/server/tests.rs` (71) |
| Agent loop | `Command` → Feed | provider, tools, store | `LoopHarness` (216), `tests/agent_loop` (127) |
| `LiveSession` | methods → Feed | store | `live_session/tests` (122) |
| UI | keys, frames ↔ daemon connection | daemon connection | ~260 sites |

### How the code works today
- **`SessionView`:**
  - `SessionView(watch::Receiver<Session>)` is at `src/agent/live_session.rs:104-124`. Every constructor returns `(LiveSession, SessionView)`.
  - `publish_if_changed` (`:478`) sends on the watch, then calls `sync_feed()`.
- **Production uses of `SessionView`:**
  - (a) A root keep-alive token in `daemon/sessions.rs` `watch_root`. It is never read.
  - (b) The child → root pipe in `agent/subagents.rs:690,715-731`: it waits on the child's view and calls `put_child` on the root (`root_subagents.rs:474-484`).
  - (c) Loop shutdown on "every view dropped" (`agent_loop.rs:468`, `active_choice.rs:262`). Production roots really end via `RootClose`, `Command::Shutdown` or the command channel closing.
- **The Feed** (`src/agent/live_session/attach.rs`):
  - `FeedHandle::attach(since)` returns an `Attachment`: `Start::{Snapshot, Events}`, then `SessionUpdate::{Committed, Delta, Live}`. There is also `Lagged`.
  - A Snapshot excludes a request's held commits until the request finishes.
  - `ChildFeeds` holds running children's feeds.
- **`Remote`'s fold** (`src/ui/store/agent/remote.rs:437-540`):
  - `fold_snapshot` applies Live Changes and installs children.
  - `fold_lines` folds per line, then `validate_folded`.
  - `Delta` is applied via `stream`, and `Live` via `apply_live`.
  - A fold failure triggers attaching again.
- **What the root reads from a child copy:** `delegation()`, `has_active_assistant_turn()` and `is_executing()` (`types/executing.rs:36-39`). All come from logged turns and Live Changes, which the Feed carries. (Corrected 2026-12-12: after a child's log write fails, the root's copy of that child also diverges and can keep RootClose from closing; miso-qk46.8.28 is won't-do.)
- **`daemon/server/tests.rs`** already runs a real `Server` over `tokio::io::duplex` with `daemon::test_support::{Fixture, Script, Gate}`.
- **`ui/store/agent/remote/fake.rs`** `FakeConnection` (`arrive`/`sent`/`reconnects_with`/`stop`) already backs `remote/tests.rs` and `run/tests/remote_transport.rs`.

### Research

| Concern | Existing solution | Decision | Current requirement |
|---|---|---|---|
| Folding updates into a Session | `Remote` fold (`remote.rs:437-540`) | modify (extract to Replica) | US-2, US-3, US-4 |
| Loop output | Feed (`attach.rs`) | reuse | US-2 |
| Loop output for tests | `SessionView` watch | delete | US-1, US-2 |
| Loop shutdown | `live.closed()` | delete; the command channel, `Shutdown` and `RootClose` remain | US-2 |
| Child → root copies | child `SessionView` in `subagents.rs` | modify (follow the child Feed) | US-3 |
| Root keep-alive | `_view` in `watch_root` | delete | US-5 |
| Server-side update encoding | `follow.rs` `wire`, `attach.rs` `live_changes`/`progress` | reuse | US-1 |
| UI's daemon dependency | `FakeConnection` | reuse | US-1 |
| UI in-process transport | `Transport::InProcess`, `LiveFixture` view, `AgentCommandSink` | delete | US-1 |
| No-Agent store | `AgentStore::detached()` (InProcess with no view) | modify (a `Remote` over `FakeConnection`) | US-1 |
| Local git probe and file scan | `run/git.rs`, `composer_picker.rs` fallbacks | delete (unreachable) | US-1 |
| Loop test harness | `LoopHarness`, `tests/agent_loop/common` | modify (wait on a Replica); move tests in-crate | US-2 |

## Architecture
- **Replica** (new module, `src/agent/replica.rs`; "Replica" is already the glossary term in `src/agent/CONTEXT.md`; Corrected 2026-12-12: T1 defines it there, it was not there before) (Corrected 2026-12-11: the cite pointed at the wrong file)
  - A pure value: a Session plus the last seq seen.
  - `new(seq, Session)` builds it from a Feed's Start (Corrected 2026-12-11: not `from_start`), and `apply(SessionUpdate) -> Result<(), NeedsAttach>` folds each update.
  - It owns the Committed/Delta/Live/Snapshot fold that `Remote` has today. It does no IO.
  - Tested as a pure function. The tests move from `remote/tests.rs` where they cover the fold.
- **`Remote`** (`ui/store/agent/remote.rs`, shrinks)
  - Converts wire `Update` to `SessionUpdate` (the inverse of `wire()`) and delegates the fold to a Replica.
  - Keeps the protocol-only concerns: recovery, restoration visibility, reply routing, installing children and stored settings.
- **`LiveSession`** (`agent/live_session.rs`, shrinks)
  - Constructors return `Self`. `publish_if_changed` only calls `sync_feed()`.
  - The `published` field, `SessionView` and `closed()` are deleted.
- **Agent loop**
  - The `live.closed()` select arms are removed.
  - A loop ends on the command channel closing, `Command::Shutdown`, `RootClose` or (for a child) going idle.
- **Subagent coordinator** (`agent/subagents.rs` `launch`)
  - After the receipt, it attaches to the child's `FeedHandle`, builds a Replica, and sends `ChildEvent::Session(replica.session())` on each applied update.
  - On `NeedsAttach` or `Lagged` it attaches again.
  - All Session events still precede `Finished` on the same channel.
- **Daemon** (`host.rs`, `sessions.rs`): `Root::spawn` returns only the `JoinHandle`, and `watch_root` drops `_view`.
- **Test rigs**
  - **Loop:** `LoopHarness` holds a `Follower`: a Feed attachment plus a Replica, driven by a task that applies updates and wakes waiters. `session_until(pred)`, `view()`, `request()` and `cancel_action()` keep their signatures, and `drop_view()` becomes `close_commands()`.
  - **`tests/agent_loop`:** moves to `src/agent/agent_loop/tests/` and its `common/` helpers use the same `Follower`.
  - **UI:** `LiveFixture` keeps a real `LiveSession` and sends one protocol Snapshot per test publish, and single Updates for `live_change` and `stream`, encoded with `protocol::encode`, into a `FakeConnection` (Corrected 2026-12-11: it does not pump the Feed) behind `AgentStore::remote(...)`. Helper names stay the same (`fixture.live.edit_for_test`, `publish_for_test`, …), but each publish needs a `drain_inbound` + `pin_root` (via the existing `deliver`/runtime helpers). The `ActionReceiver` helpers read `wire.sent()` and answer with `ServerResult::Reply`. `detached()` is a `Remote` over a `FakeConnection` holding an empty Session.
- **Modules that grow:**

| Module | Gains |
|---|---|
| `src/agent/replica.rs` (new) | the fold |
| `src/agent/agent_loop/harness.rs` | `Follower` in place of `SessionView` (net about zero) |
| `src/agent/subagents.rs` | child Feed follow in place of the view wait (net small) |
| `src/ui/store/test_support.rs` | Feed → `FakeConnection` pump in place of the view |

## API Design
- No protocol or Client API changes.
- **Internal API changes:**
  - `LiveSession::start*` returns `Self`.
  - `Replica` is `pub(crate)`.
  - `Root::spawn` returns `JoinHandle`.
  - `AgentStore::new(view, sink)`, `with_sink`, `attach_view` and `AgentCommandSink` are deleted.
  - The update encodings live in `src/protocol` (Corrected 2026-12-11: not exposed from `daemon::server`), shared by the server and the UI test support.

## Data Model
No changes. Session Log, Snapshot and wire formats are untouched.

## Trade-offs
- **Considered: keep `SessionView` as an internal child pipe and make only the UI test-only.**
  - Rejected: it leaves a second publish path whose only consumers are tests and the coordinator. The coordinator would then see a different child Session than Clients do.
- **Considered: an `on_publish` hook for children.**
  - Rejected: it's a second publish path that sees live-only edits Clients never get.
- **Considered: a `#[doc(hidden)] pub follow()` for the external `tests/agent_loop`.**
  - Rejected: it widens the API for tests only (ADR-0003).
- **Considered: driving loop tests through the `Server`.**
  - Rejected: the protocol belongs to the `Server` and system layers, while loop tests test the loop's own API (Commands in, Feed out).
- **Considered: UI tests over a real in-process `Server`.**
  - Rejected for the UI layer: its dependency is the daemon connection, which is faked. The `Server`'s behaviour is pinned at its own layer.
- **Known limitations:**
  - (Corrected 2026-12-11: the coalescing is not kept.) Watch coalescing is lost for child copies, so every child update becomes one cheap `put_child`. Coalesce in `next_child_event` if profiling shows a need. (Corrected 2026-12-12: ChildFollower does coalesce per wake; the burst between two looks folds into one version.)
  - Child copies lag a request's held commits, as Clients do.
  - Migrating about 600 test sites will surface in-process assumptions; each is fixed to the real path.

## Open Questions
- Does any `RootClose` decision rely on a child's held (not yet broadcast) commits? To be answered by the lagging-child test in US-3 before the coordinator batch lands.
- Does `tests/agent_loop` fit the 1000-line limit once moved? `persistence.rs` is 947 and `questions.rs` 924; the helpers must not grow them.
