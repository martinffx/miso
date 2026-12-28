# Layers and ADRs

## Boundaries (ADR-0008, ADR-0025)

Crate boundaries enforce the layers; `miso-core` (`crates/core`) holds data types and pure rules, with no orchestration.

- UI sends the Agent `Command`s (`crates/agent/loop/src/command.rs`, carrying an `Action` from `crates/core/src/protocol.rs`) and reads the Session through the Agent Store's `Remote`, which folds the Daemon's Feed (`crates/ui/store/src/agent/remote.rs`). It never writes the Session.
- The Agent reaches models only through `trait Provider` (`crates/core/src/provider/trait_def.rs`) and the UI only through the Feed.
- The UI never imports providers; nothing below the UI imports it. `Same` lives in `crates/core/src/identity.rs` so Agent and UI share it without the Agent importing the UI.
- `crates/ui/components/src/memo.rs` and `scroll_list.rs` import only `miso_core::identity`.
- Composition root is `src/app.rs`; wire new cross-layer pieces there.

The crates enforce the layers: the agent lists no provider or UI crate in its `[dependencies]`, and the UI crates list neither the agent nor a provider. Check before merging: `cargo tree -p <crate> -e normal --depth 1`. A dev-dependency may point further up only if it makes no cycle.

## ADR index

Read the ADR itself before changing the area. One line each:

| ADR | Summary |
| --- | --- |
| 0001-approved-unsandboxed-shell-execution | Shell calls ran unsandboxed with Miso's full authority after approval (amended by 0017: sandboxed by default). (Note: a second 0001 file, prioritize-user-requested-tool-work, also exists.) |
| 0002-private-session-store-permissions | Store dirs `0700`, session files `0600`. |
| 0003-type-driven-simplification-and-file-size | Parse don't validate, impossible states, test at edges; file size is a signal. |
| 0004-shell-permission-rules | Permission rules reduce prompts; not a security boundary. |
| 0005-workspace-boundary-guard | Commands reaching outside the workspace always prompt. |
| 0006-alpha-release-and-versioning | Semver from commits from 1.0.0; draft GitHub Release per push to `main`. |
| 0007-minimal-terminal-only-scope | Terminal-only, keyboard-first, plugin-free. |
| 0008-event-driven-layered-architecture | Layered UI / Agent / Provider; Agent actor owns Session. |
| 0009-native-scrollback-inline-viewport | Scrollback Mode: inline Viewport plus Native Scrollback (amended by 0024). |
| 0010-stateless-provider-calls | Every provider request carries the whole projection. |
| 0011-session-as-persistent-shared-state | Session is persistent immutable data; it changes only by Session Events, saved in an append-only Session Log (amended). |
| 0012-change-detection-by-structural-sharing | Copy-on-write plus `Same` by pointer; no-ops publish nothing. |
| 0013-lazy-typed-views-over-the-published-session | Typed props from O(1) selectors, `Same`-gated; the frame tick replaces the wake (amended). |
| 0014-react-style-components-stores-and-a-frame-tick | tuirealm Views with local state, Agent and UI Stores, a frame tick (120 a second, slower at rest) with named steps. |
| 0015-agent-daemon-and-client-protocol | One Agent daemon serves many Clients over an ACP-shaped protocol. |
| 0016-auto-approval-by-a-decision-model | Opt-in Decision Model reviews waiting calls (approve, deny, escalate); not a security boundary. |
| 0017-yolo-mode | Opt-in Yolo Mode: shell calls skip prompts; readable in-workspace calls run and the rest are refused, except a program at an outside path, which follows the Permission Rules. |
| 0018-os-native-shell-sandbox | Shell calls run in an OS sandbox (Seatbelt, bwrap) by default (gating amended by 0023). |
| 0019-claude-process-as-a-cache | The Claude provider keeps one `claude` process per Session as a cache only; the Session stays the source of truth (amends 0010). |
| 0020-lasting-subagents | A Subagent is lasting: one loop per Assignment, and a message to an idle Subagent opens the next Assignment from its saved Session. |
| 0021-providers-are-configuration | Providers are config entries with an open name; built-in profiles keep code for what config cannot express. |
| 0022-mcp-servers | MCP servers from `miso.toml` (stdio, HTTP); every call gated by MCP Rules, Yolo Mode or approval; servers run outside the Sandbox. |
| 0023-permissions-decide-the-sandbox-contains | Every model Shell Call is gated by rules, Auto Approval, then the user; the Sandbox only contains it and is never mentioned in a prompt. |
| 0024-fullscreen-mode | Fullscreen Mode is the default and Miso scrolls the Transcript itself; Scrollback Mode (`fullscreen = false`) is frozen and will be removed. |
| 0025-workspace-crates | Miso is a workspace of crates cut along its layers; public traits only where behaviour varies. |

## CONTEXT.md rules

Files: `CONTEXT.md` (product and session), `crates/agent/CONTEXT.md`, `crates/provider/http/CONTEXT.md`, `crates/provider/CONTEXT.md`, `crates/ui/CONTEXT.md`.

- Define a term once, in the file of the module that owns it.
- Name types and functions with glossary terms; avoid the `_Avoid_` words listed with each term.
- Update the owning file in the same change as the code.
- Glossary only: no implementation detail, file paths or how-to.

## When to write an ADR

Only when the decision is hard to reverse, surprising without context, and a real trade-off. Copy the section shape of `docs/adr/0014-react-style-components-stores-and-a-frame-tick.md` (Status, Context, Decision, Considered Options, Consequences), take the next number, and add it to the Documentation Map in `AGENTS.md`. Otherwise record the decision in the PR or the owning `CONTEXT.md` if it is vocabulary.
