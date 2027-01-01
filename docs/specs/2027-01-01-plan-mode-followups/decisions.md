# Decisions: Plan Mode follow-ups

Answers settled during the unattended run, for review. Where one differs from `plan.json`, this file wins.

## T3: the real decision code needs a harness change outside the task's files

- **Answer:** `crates/agent/loop/src/agent_loop/feed_driver.rs`, test support only, gains scenarios with a plan.
- **Why:** it is the only way an ACP test can run the real decisions, which the task asks for.
- **Source:** fix/plan-mode-leftovers, T3

## T3: what an editor shows after Approve with a clean context

- **Answer:** unchanged: the planning prompt ends as cancelled, and a message queued during the review runs in the planning Session. A test now holds the first.
- **Why:** no design says otherwise, the build is in another Session, and the second is the accepted limit in the Plan Mode design.
- **Source:** fix/plan-mode-leftovers, T3

## T1: a too-old Daemon could not be restarted from the new miso

- **Answer:** added as T6. `miso` in a terminal asks once, then stops the too-old Daemon and connects. Declining, `miso -p` and `miso acp` fail with "the daemon is too old for this miso; run miso in a terminal to restart it".
- **Why:** ADR-0015 and a human decision (`docs/specs/2026-12-01-agent-daemon/decisions.md`, P5) promise the offer. The code exited instead, and US-4a was edited to match it with no decision recorded. "Quit every miso" leaves the Daemon up for 5 minutes, and each retry starts them again. T1 makes this reachable, since v0.1.0 is the first release with an older peer.
- **Source:** Resolver, fix/plan-mode-leftovers, after T1

## Follow-up pass, T3: a recorded cause tells steering from a Cancel

- **Answer:** the Client reads the interrupted turn's recorded cause. `decided_between`, which T3 extended, is gone. A terminal that sends its queued messages at once no longer ends an editor's prompt as cancelled. A prompt whose turn was steered also ends as cancelled if the user stops the Session before the next reply begins. Leaving Plan Mode counts as such a stop, also after steering. Through `/reload` it does once the reply has begun.
- **Why:** the cause is in the line the Client folds, and v0.1.0 already recorded it. Without the last rule such a stop read as "the model's response ended early", which T3 had brought in for Approve and Revise. Replaces T3's description in `plan.json`; its acceptance is unchanged.
- **Source:** Resolver, follow-up pass

## Follow-up pass, T4: the login shell takes the spawn lock too

- **Answer:** added, though the design names only Claude, shell and MCP.
- **Why:** it can live 5 s against a Shell Call's 2 s drain limit, and Sessions that wake together run both. One line now that the lock is in `miso-core`.
- **Source:** Resolver, follow-up pass

## Follow-up pass: left as they are

- **`/reload` that leaves Plan Mode before the reply begins:** an editor's prompt ends as failed, not cancelled. The reload names no request, and a loading message it takes back looks the same as one whose file could not be loaded. Counting it as a stop would hide that error. The same holds for a stop that a lagging connection never saw.
- **9, code for a Daemon without `sessions` or piped text:** kept, and the two notes in `docs/usage.md` are removed. v0.1.0 had both, so no supported Daemon reaches it. Older than this branch and harmless. Tracker: P4 chore.
- **12, `viewed_agent.rs` has no sound mark test:** the old border was only too long and was clipped at the edge, so no frame differs and a test could not fail.
- **13, `Scenario::PlanHeld` and its test:** they cover existing behaviour, a withheld review seen from an editor. They pass and cost little.
- **14, no ACP test for an Approve whose draft cannot be read:** it settles the call as Failed and then takes the same `after_decision` path as Revise, which is tested. The Client no longer looks at the call's status.
- **15, two terminals answer yes at once:** the window is between one `hello` and its `shutdown`. The loser exits with "lost the daemon", and running `miso` again works. Nothing is lost.
- **16, "could not open the session: the daemon did not stop":** it is true and names the cause. An error variant for a rare failure is not worth it.
- **17, tui-textarea-2 counts sound marks as 0:** a long line of them is cut at the right edge. Only the library can fix it. Tracker: P4, together with 18.
- **18, `sanitize_terminal_text` counts sound marks as 0 before a tab:** text after the tab is one cell off per mark. Older than this branch and cosmetic, and in the editor it matches how the widget draws the tab, so it should change together with 17.
- **Source:** Resolver, follow-up pass
