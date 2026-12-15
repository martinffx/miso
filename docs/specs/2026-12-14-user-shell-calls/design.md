# User Shell Calls

Status: approved (grill session 2026-12-14, bd miso-v778).

## Context
The user wants to run shell commands from the Composer by typing `!`, the way Claude Code, Codex and opencode do. Miso already materializes user-requested Tool Items (File References, Skill Invocations) inside a User Turn before inference, gives that work priority (ADR-0001), and projects it to the model as synthetic native call/output pairs (`docs/specs/2026-07-22-file-reference-projections`). `!cmd` fits that model as a user-requested Shell Tool Item.

## Decisions (grill session, settled)
1. **Effect:** `!cmd` records a User Turn holding a **User Shell Call**. Output shows in the transcript; once it finishes it starts a Provider call, so the model answers the output, unless the user cancelled it. If a prompt or turn is pending, it rides along in that call.
2. **Gate:** no approval, no Permission Rules; runs in every Mode including plan. Same Workspace Root, interpreter, timeout, output caps and closed stdin as the Shell Tool.
3. **Shell Draft:** `!` typed (or pasted) as the first character of an empty draft opens a Shell Draft: the `!` becomes the prompt glyph and the Composer border takes the accent colour.
4. **Leaving:** Esc, Ctrl-C, or Backspace on an empty draft. The first Esc/Ctrl-C only closes the Shell Draft; the next one interrupts/cancels a running turn as usual. Text is kept as an ordinary prompt draft.
5. **Not sticky:** submitting returns to a prompt draft. Enter on an empty Shell Draft does nothing.
6. **While busy:** `!cmd` during an Assistant Turn runs at once with non-preemptive user-requested priority (ADR-0001). It is always its own User Turn and closes the Steering accumulation, so text typed after it lands in a later turn; the model sees it at the same safe boundary as Steering.
14. **Recorded User Turn:** a settled User Shell Call turn becomes `Recorded`, not `Ready`. `can_start_provider_call` counts a Recorded turn, but only an open start latch starts a call: the latch opens when a User Shell Call finishes (`Completed` or `Failed`), never when it is cancelled, and `select_ready_user_turns` takes Recorded turns along with Ready ones, in Session order, into that call. A restart reads Ready turns only, so a recovered Recorded turn starts nothing.
15. **Order:** while a User Shell Call runs, no fresh Provider call starts; a prompt typed meanwhile waits and goes in the same call after the shell output, in typed order. A Recorded turn interrupts an Assistant Turn at a tool boundary the way Ready Steering does. (Added in planning.)
7. **Cancel:** Esc/Ctrl-C while a User Shell Call runs kills it; the Tool Item settles with its partial output (`Interrupted` once started, `Cancelled` before) and the turn becomes Recorded (not restored to the Composer). Shutdown, `/clear` and daemon restart settle a running User Shell Call the same way.
8. **Projection:** only a synthetic native `shell` function_call/output pair, reusing the File Reference synthetic-history path (there is no prose fallback; see decisions.md). The `!cmd` text is not sent, because it reads as a request to run it. Every shell result, the model's own included, reaches the model as readable text (`exit code`, then `stdout` and `stderr`); the stored result is unchanged.
9. **History:** stored in Composer History with its kind; recalling it reopens a Shell Draft with `cmd`.
10. **Literal text:** no pickers in a Shell Draft; no File References or Slash Commands parsed.
11. **Mode Line:** shows `! shell command (esc to exit)` in the accent colour while a Shell Draft is open; Shift+Tab still cycles the Mode.
12. **Protocol:** typed. New `Action::SubmitShell { submission_id, command }` beside `Action::SubmitComposer` (`src/agent/protocol.rs:143`); the Agent never parses `!`.
13. **Transcript:** rendered as a shell ItemCard titled `shell(cmd)` with a `>` marker instead of `⏺`, and no separate `!cmd` prompt line. While it runs, in Quiet and Verbose Mode, it shows the last 3 lines of Live Output under `⎿`, a count of the earlier lines that keeps climbing past the Live Output cap, and a timer that ticks once a second (`⎿  (14s)` while there is no output yet). Once it ends, however it ended, it is that one header line, its `>` coloured by the outcome. The model's own shell call shows the same tail under `⏺` while it runs and is unchanged once finished.

## Domain docs to update (same change)
- `src/ui/CONTEXT.md`: add **Shell Draft** (avoid: shell mode, Bash mode); update Composer, Composer History, Mode Line, Exit Confirmation (Ctrl-C first closes a Shell Draft).
- `src/agent/CONTEXT.md`: add **User Shell Call**; extend Tool Item ("User-requested File Reference reads, Skill Invocations and User Shell Calls belong to their User Turn").
- `CONTEXT.md` Shell Tool: note User Shell Calls share its execution but skip the gate.
- ADR-0001: extend priority to User Shell Calls (or a short new ADR, since running unapproved commands as user work is a trade-off worth recording).

## Implementation outline
Per `miso-development` routing; deliver as a Spec-backed Plan (`docs/specs/2026-12-14-user-shell-calls/`).
- **Agent:** `Action::SubmitShell` → User Turn with a User Shell Call run by `src/agent/agent_loop/user_shell.rs` (not the materialization coordinator), executing through `src/agent/tools/shell.rs` without the approval gate; Ungated clearance; cancel settles Cancelled with partial output.
- **Projection:** `src/agent/projection.rs` emits the synthetic `shell` pair like File Reference reads.
- **UI:** Composer Store gains the Shell Draft state (`src/ui/store/`), Composer handles entry/exit keys (`src/ui/realm/components/composer.rs`, interrupt precedence in `src/ui/realm/interrupt/`), Mode Line hint, theme accent, history entry kind.
- **Daemon:** protocol serde for the new Action (both `daemon` feature builds).

## Verification
- `make lint`, `make test` (there is no `daemon` Cargo feature; the daemon is always built).
- Agent tests: SubmitShell idle → User Turn + settled Tool Item, no Provider call; during Assistant Turn → Steering, seen at next boundary; cancel → Cancelled with partial output; plan Mode allowed; no approval prompt.
- Projection test: exact user message / synthetic call / output order.
- Composer tests: `!` enter, Esc/Ctrl-C/Backspace exit with text kept, Esc precedence over Interrupt, history recall, no pickers, Mode Line text.
- Manual: run `cargo run`, type `!git status`, then ask the model about it.
