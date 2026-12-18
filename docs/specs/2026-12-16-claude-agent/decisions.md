# Unattended Decisions

## T8: ADR number 0018 is taken

- **Answer:** The ADR is `docs/adr/0019-claude-process-as-a-cache.md`, and the ADR list in `AGENTS.md` names it.
- **Why:** `docs/adr/0018-os-native-shell-sandbox.md` landed on `main` after the plan was written.
- **Source:** Start, approved by the maintainer

## T1, T3, T8: Claude Code may run git in an untrusted folder

- **Answer:** The spike records whether `claude` runs git for its prompt and how to turn it off; T3 and T8 apply the result.
- **Why:** `main` avoids running Miso's own git in an untrusted root while a sandbox is active (ADR-0018).
- **Source:** Start, approved by the maintainer

## T3, T5, T8: Claude Code's git reads cannot be fully switched off

- **Answer:** Always start `claude` in the Workspace Root, with `CLAUDE_CODE_DISABLE_GIT_INSTRUCTIONS=1`, and require version 2.1.340. `CallScope` gets no trust field. ADR-0019 records the remaining reads. Git is made harmless, not switched off.
- **Why:** A few reads remain, but Claude Code disables hooks, fsmonitor and lazy fetch on them, and a planted hostile repository ran nothing on 2.1.340 or 2.1.350. A neutral directory would make Claude Code report the wrong one and change the agreed launch directory.
- **Source:** Loop batch 1

## T3: Removing three environment variables is not enough

- **Answer:** Also remove `CLAUDE_CODE_EFFORT_LEVEL` and `CLAUDE_AGENT_SDK_MCP_NO_PREFIX`, and set the five variables in `spike.md`'s launch recipe. `design.md` is updated.
- **Why:** The first overrides `--effort` and the second drops the `mcp__miso__` prefix; the five set the isolation and the unlimited wait the design asks for.
- **Source:** Loop batch 1

## T10, T11: `claude_code_prompt = false` is not only Miso's prompt

- **Answer:** Send Miso's prompt as `systemPrompt`, and document that Claude Code still adds an identity line, an environment block and, on a plan login, the account email. `design.md` now says "replaces".
- **Why:** Seen in the captured request. US-7 asks to drop Claude Code's prompt, which holds.
- **Source:** Loop batch 1

## T3, T4, T8: Text "exactly as written"

- **Answer:** Always send `client_composed: true`. Queue text before answering calls and accept the note Claude Code wraps around text sent mid-turn.
- **Why:** The text itself arrives unchanged, and waiting for the turn to end would break "one reply covers both".
- **Source:** Loop batch 1

## T4, T8, T11: A held call "without a timeout"

- **Answer:** The crate has no timer. If Claude Code gave up on a held call before Miso answers, the provider closes the process and replays. Document the limit.
- **Why:** Claude Code's documented default is about 28 hours; a replay keeps US-2's "however long I take".
- **Source:** Loop batch 1

## T2, T3: Detecting a logged-out `claude`

- **Answer:** Logged out means `account.tokenSource` is `none` with no `apiKeySource` in the `initialize` reply. Parse that into a login state once, drop the email, and never log the account or the body of an unknown message.
- **Why:** The `init` message reports `apiKeySource: none` both for a plan login and when logged out.
- **Source:** Loop batch 1

## T3, T8, T11: Gaps in the launch recipe

- **Answer:** A handshake without `claude_code_version`, or an exit on an unknown flag, counts as too old. The full text of any tool description over 4,096 characters also goes in Miso's prompt. Document that administrator-managed Claude settings still apply.
- **Why:** Claude Code cuts longer descriptions, and `spawn_agent` lists every agent with no limit (`src/agent/tools/subagent.rs`).
- **Source:** Loop batch 1

## T9: The idle-close test needs tokio's paused clock

- **Answer:** Enable tokio's `test-util` feature in the root `[dev-dependencies]`, a file T9 did not list. `Cargo.lock` is unchanged.
- **Why:** `cargo test --lib` does not compile `tokio::time::pause` without it. It is a test feature of an existing dependency, so nothing new ships.
- **Source:** Loop batch 4

## T9: A cancel while tools wait does not kill the process at once

- **Answer:** Keep the behaviour and state it in ADR-0019. The process is unused from then on and goes at the next message or the Session's end; there is at most one per Session.
- **Why:** The stream already ended at `Done`, so the provider gets no signal (`design.md`, "Cancelling drops the stream. The provider gets no other signal"), and a process waiting on tools is never closed by time. The next message still replays, as the design asks.
- **Source:** Loop batch 4

## T10: A missing `claude` must not block choosing it, but `Missing` blocks

- **Answer:** `CredentialStatus` stays as it is on the wire. `CredentialStatus::readiness(kind)` in `src/auth.rs` is the one rule: `claude-agent` is always `Unchecked` with a note, and only `Blocked` refuses, in the pickers and for Auto Approval. `claude-agent` always resolves to `ResolvedAuth::ClaudeCode`, so Miso starts without `claude` and the first message explains what to install. The pickers, the config prompt, `review_outcomes.rs`, the crate's lookup and `src/auth/CONTEXT.md` change beyond T10's file list.
- **Why:** The status crosses the Protocol (`src/agent/protocol.rs`), and the design allows no change there. Calls use the Session's PATH, so the Daemon's PATH cannot justify a refusal.
- **Source:** Loop batch 5

## T2: `main` deleted `release-plz.toml`

- **Answer:** Merge `origin/main` into the branch and accept the deletion. The crate stays `publish = false` and needs nothing from the new release flow, so its `dist` setting goes too. Before a rebase merge the maintainer must rebase the branch locally and drop `release-plz.toml` at `d77e514d`.
- **Why:** The PR would conflict otherwise, and rewriting history is not authorized for this run.
- **Source:** Loop batch 5

## T11: After a cancel, Claude ran the cancelled request again

- **Answer:** The projection now says which entries a call submits (`PromptProjection::submits`) and what an interrupted reply left out (`PromptTurn::Stopped`). A History Replay treats only the submitted entries as new, and records a stopped reply in the history with a note to leave its work alone unless asked. The Responses client drops `Stopped`, so other providers' requests stay the same.
- **Why:** The replay guessed what was new from position, and the projection leaves out cancelled calls, so a cancelled request looked like a new one. It ran again in all 5 hand checks, which breaks US-4.
- **Not covered:** A message cancelled before the first event goes back to `Ready` and is sent with the next one, on every provider. That is existing, tested behaviour, so it is filed in `bd`, not changed here.
- **Source:** Loop batch 5

## Review round 1: Broken replies and bare tool names

- **Answer:** Set `CLAUDE_CODE_DISABLE_NONSTREAMING_FALLBACK=1`, a sixth variable beside the five of T3. Ignore a tool call without the `mcp__miso__` prefix.
- **Why:** Both were measured on the real program against a fake API (2.1.340 and 2.1.351). A reply resent without streaming comes only as an `assistant` message, so its text was lost or its tool call hung. Claude Code refuses a bare name itself and Claude calls again, so Miso ran the command twice.
- **Source:** Branch review, round 1

## Follow-up pass: what was left as it is

- **Cut or refused replies:** Their text is joined to what follows as it came. Claude Code may resume mid-sentence, text cannot be taken back, and an error would lose replies that recover.
- **Null token counts:** They end the call. Only the fake API sent them.
- **A line that is not JSON:** It ends the call, on purpose: the protocol is not documented, so a surprise should show.
- **A process that died between calls** is still replaced inside the same call, as ADR-0019 decides.
- **Reviews in parallel** each start their own `claude`. A slow review goes to the user, so it fails safe.
- **The `Recorder` test fake** stays: its tests assert the order of calls and `end_session`.
- **Source:** Branch review, rounds 1 and 2

## After the run: no model switch on a flagged message

- **Answer:** Set `CLAUDE_CODE_DISABLE_REFUSAL_FALLBACK=1`, a seventh variable. The user decided this.
- **Why:** Measured on 2.1.352 against a fake API: Claude Code asks a flagged message once more on the same model, then switches (Opus 5.5 to Opus 4.8), and Miso showed nothing. With the variable the turn ends with Claude Code's own error. The single retry on the same model stays.
- **Not checked:** the minimum version, 2.1.340, and a real refusal.
- **Source:** PR review

## After the run: a result for an older text does not end the call (miso-hsdd)

- **Answer:** A call remembers the uuid of the last user text it wrote (`send_user` returns it). A success `result` whose `user_message_uuids` lacks that uuid does not end the call: the mapper goes back to waiting and reads on. An error result still ends it; a result listing no uuids (the field absent) ends it too, as does a call that wrote no text.
- **Why:** Measured on 2.1.341 and 2.1.352 against a fake API: text written while a final reply streams always gets its own later `result`, naming only that text. Miso can still lose the order: it ends a call at `message_stop` after a `mcp__miso__` tool block, but when Claude Code does not run the tool (stream cut inside the block and resumed, or a refusal after a whole call) it carries on alone. Miso then wrote the next text, read the carried-on reply's `result` (naming only the older text) and parked the process, leaving the reply to the new text unread, so every reply came one message late.
- **Absent field:** All 626 recorded results (2.1.341, 2.1.352) list it, so absent is only a hypothetical older `claude`. Ending there keeps the old behaviour and cannot hang; an empty list is a statement, and it keeps waiting.
- **The two `*_then_tool` hangs:** `cut_in_tool_resume_then_tool` and `cut_toolonly_retry_then_tool` were not Miso's. The 6-run summary came from a harness (`steer.py`) that did not answer the resumed turn's second, real tool call before sending TEXT3, so Claude Code waited for it. With that call answered, as Miso does (call 3 carries its result), all runs of both cases end with one `result` naming TEXT1 and TEXT2, then TEXT3 gets its own. The test `a_resumed_turn_that_goes_on_to_a_tool_is_answered_by_the_end` pins it and passes without a change.
- **Evidence:** `summary-steer-2.1.352.txt` and `steer.py`; test `a_result_that_answers_only_an_older_text_does_not_end_the_call`.
- **Source:** Follow-up miso-hsdd

## After the run: stop `claude` with a SIGTERM first (miso-bymo)

- **Answer:** Dropping a `ClaudeProcess` sends SIGTERM to `claude` alone and returns at once. A detached thread waits up to `stop_grace` (3 s in Miso, a `StartOptions` field so tests can shorten it) for the leader to exit, then SIGKILLs the whole group and reaps it. The group kill follows an exit too, so children do not outlive it. It runs while the leader is still unreaped (found with `waitid` and `WNOWAIT`), so the group id cannot belong to anything else. No exit was seen is still the only case that signals.
- **Why:** Measured on 2.1.352 in a sandbox with made-up tokens and a fake token server (`summary-bymo-2.1.352.txt`): a SIGKILL of the group between the OAuth token rotating and `claude` saving it left the user signed out (8 of 8). SIGTERM saved it when the token reply took under about 2 s (8 of 8) and failed at 2.8 s, where `claude` gives up after 2 s. Closing stdin always saved it but lets the whole turn finish. An idle stop takes 5 to 50 ms, so the grace costs a cancel nothing.
- **Miso ending in the grace:** the thread ends with it. `claude` has its SIGTERM and exits on its own about 5 s after its parent.
- **Not done:** if the thread cannot start, the child is killed at once by `KillOnDrop`, as before. A reply slower than 2 s still loses the login.
- **Source:** Follow-up miso-bymo

