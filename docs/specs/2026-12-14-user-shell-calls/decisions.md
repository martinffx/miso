# Unattended Decisions

Decisions spec-loop took in the human's place. Review each in the PR.

## T3: design decision 8 names a "prose fallback" that does not exist

- **Answer:** A Recorded turn projects only through the native synthetic call/output path, which is the inline user Tool Item loop in `prompt_turns_with_limits`. No prose fallback was added.
- **Why:** `docs/specs/2026-07-22-file-reference-projections/design.md:629` says "there is no prose fallback", and neither `src/agent/projection.rs` nor `src/provider/responses_client.rs` has one. Inventing one would add scope beyond the design's intent.
- **Source:** Loop batch 1

## T5: Live Output for a User Shell Call needs `src/ui/views/tool_progress.rs`, which plan.json does not list

- **Answer:** T5 also owns `src/ui/views/tool_progress.rs`. `tool_progress_output` now iterates User Turn tool items as well: Running items whose kind is Shell. The signature and the Assistant path are unchanged. A test through `StreamSection::sync` asserts that the Live Output appears.
- **Why:** `tool_progress_output` read only Assistant items (`src/ui/views/tool_progress.rs:18-21`), and the production map comes from it (`src/ui/views/stream_section.rs:144`), so decision 13's Live Output never reached the screen. No listed file can fix this without duplicating the chunk decoding.
- **Source:** Loop batch 1

## Finish review round 1, R1: Composer History encoded the draft kind as a leading `!`

- **Answer:** History entries and the browsing stash now carry `(DraftKind, String)`, and `DraftKind::encode/decode` are gone. Design decision 9 and the Composer History glossary entry now say an entry keeps its kind. Recall still reopens a Shell Draft with `cmd`.
- **Why:** A prompt that starts with `!` (from Home+`!`, closing a Shell Draft that holds `!x`, or restoring `!important`) was recalled as a Shell Draft. Enter would then run it as an ungated User Shell Call (`src/ui/store/composer.rs` decode). Composer History is in memory for one run, so no stored contract changes.
- **Source:** Finish review round 1

## Finish review round 1, R2 and R5: "settled" was keyed on the Recorded status, which a later call moves on

- **Answer:** The new `UserTurn::holds_settled_user_shell_call` is derived from content. The stable prefix in `commit.rs` and the Current Run skip in `current_run.rs` use it in place of `status == Recorded`.
- **Why:** The next fresh call moves a Recorded turn to Submitting and then Done. A resize or Verbosity toggle while it was Submitting duplicated it in scrollback. Once it reached Done, it restarted the Current Run at the shell command's start time.
- **Source:** Finish review round 1

## Finish review round 1, R3: a Recorded turn after an open Assistant Turn was committed

- **Answer:** `draft_turn` now closes the stable prefix at the end of any Streaming or AwaitingToolResponse Assistant Turn. This replaces the narrower empty-Response check.
- **Why:** A `!cmd` run mid-turn can settle while the continuation is still to come. The continuation then grew the Assistant Turn above lines already committed, which lost reply lines and duplicated the shell turn. Before User Shell Calls, nothing stable could follow an open Assistant Turn, so the rule changes nothing else.
- **Source:** Finish review round 1

## Finish review round 1, R4: tests repeated at a higher level (testing.md:13)

- **Answer:** Deleted the UiHarness tests for Enter-on-empty, Backspace-closes and no-picker, the `submit.rs` loop test, and the duplicate Recorded-commit Stream Section test. The behaviour stays covered at component, store and projection level.
- **Why:** The rule says "Test a step, a component or a store at its own level, not here."
- **Source:** Finish review round 1

## A finished `!cmd` calls the model, and shows the standard shell card

- **Answer:** A User Shell Call that runs to its end (`Completed` or `Failed`) opens the start latch, so an idle `!cmd` starts a Provider call carrying the command and its output. A cancelled or interrupted one starts none. The shell turn renders as the standard shell card (`shell(cmd)`), with no `> !cmd` line.
- **Why:** The human tried the feature and wants `!cmd` sent to the model as the prompt when nothing else is pending. This reverses design decisions 1 and 14 ("never starts a Provider call itself"). Rendering both a prompt line and a `shell(cmd)` card showed the command twice.
- **Source:** user feedback on PR #116

## The model gets only the call and its output, as readable text

- **Answer:** A User Turn holding a shell call projects to the synthetic `shell` call and its output and nothing else: the `!cmd` text is not sent, also when it opens the Session. Every shell result, the model's own included, projects as text (`exit code: N`, then non-empty `stdout` and `stderr`, with a note for a truncated stream, a timeout, a signal or an interruption). The stored result is unchanged, so old Sessions benefit too.
- **Why:** In a live test the model ran `bd ready` again after the user's `!bd ready`. The message read as a request to run it, and the output reached the model as an escaped JSON blob with `"stdout_truncated":true`. If a provider rejects a Session that opens with a call and no message, the user sees that error.
- **Source:** user feedback on PR #116

## A running shell call publishes when it started

- **Answer:** `ToolProgress` gains `started_at`. The loop publishes it when the scheduler starts a shell call (the model's or the user's), with no output, so a silent command still has a timer. Output updates carry it over, and the Session's fold of the settled item removes the progress here and in every Replica. The shell also counts every line it writes, because the capped Live Output cannot say how many were dropped. A provider error clears only the model's progress, so a running `!cmd` keeps its output and timer (miso-v778.14).
- **Why:** The UI shows the last 3 lines, a count of the earlier ones and a ticking timer while a shell runs.
- **Source:** user feedback on PR #116

## The provider request body is logged at trace level

- **Answer:** `send_request` logs the serialized Responses request body with `tracing::trace!`, built only when trace is enabled. It never logs headers, because they hold the credentials.
- **Why:** After the `!bd ready` test the model's input could not be seen, so we could not tell whether it got the output. The body holds the conversation, and goes only to the local Miso log file.
- **Source:** user feedback on PR #116

## A running shell shows its last lines and a timer, and a finished `!cmd` is one line

- **Answer:** A running shell call (the user's with `>`, the model's with `⏺`) draws up to 3 lines of its output under `⎿`, then the timer after the last line, in both Verbosity modes. A row `... N earlier lines` comes first when more were written; the Agent counts every line at the source, so the count keeps climbing after the capped Live Output stops growing. The Stream Section gets the clock in whole seconds only while a Tool Progress carries a start time, so it redraws once a second for the timer and not at all otherwise. The Stream Section never commits a running shell's lines, so the one line left when it ends is committed once. A finished `!cmd` has no body in either mode; its `>` is coloured as the `⏺` is. A running child's Agent Row still shows only its latest header.
- **Why:** The user wanted to see the command work, as in Claude Code, and the transcript should hold one line per `!cmd` afterwards. The model reads the output, so the transcript need not repeat it.
- **Source:** user feedback on PR #116

## A `!cmd` runs outside the Sandbox, a failed one shows why, and an empty checklist is not sent

- **Answer:** A User Shell Call runs unsandboxed, with the full Client Environment and no prompt, in every Sandbox Mode (ADR-0018); this narrows design decision 2. It also replaces the end of design decision 13, where a finished call is one header line however it ended: a failed one's settled card shows the last 3 lines of its stored output (stdout then stderr), in both Verbosity modes, or the error when it could not run; when the output was truncated it shows no count of earlier lines, which is no longer known. The runtime checklist message's label says it is from Miso and not from the user. Without todos a Responses or Chat Completions request carries it only when it would otherwise end with the assistant's text or reasoning (a prompt or `!cmd` sent before a running reply's first event, or text or a thought after a tool call) or hold no message, because some providers refuse such a request (Chat Completions drops reasoning, so it sometimes carries the message without needing it); a History Replay carries it only with todos.
- **Why:** `!bd ready` in a linked worktree failed in the Sandbox with "operation not permitted", its one-line card hid why, and the model took the empty checklist that ended the request for the user's message and asked to run the command again.
- **Source:** user feedback (miso-6717)
