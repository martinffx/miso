## T4: Provider Call fixture missing from the task paths

- **Answer:** Update the `streaming_call` fixture in `crates/agent/loop/src/agent_loop/tests.rs` to supply the requested model and a measured empty projection to `ProviderCall::start`. Keep all assertions.
- **Why:** The fixture directly called `start` with a bare Model ID. T4 pairs the Model ID with a Context Estimate for every call. The Agent loop tests exercise the fixture with the revised signature.
- **Source:** `feat/usage-context`, batch 1, T4 Resolver.

## T3: Skill listing key order differs between test builds

- **Answer:** Serialize the expected Skill listing with `serde_json::json!` in the same field order as `SkillTool::new`. Keep the rendered content and byte-count assertions.
- **Why:** The ACP dependencies enable `serde_json/preserve_order` in the workspace. The Agent alone sorts keys, so the fixed JSON string failed the workspace check.
- **Source:** `feat/usage-context`, batch 1, workspace test gate and T3 Resolver.

## T10: Leader menu fixtures count the original 16 commands

- **Answer:** Update both Which-key counts and its column check for 18 built-ins. Describe `/usage` as “Show session token counts and costs”.
- **Why:** Both new commands have default bindings. The original description also matched the Command Picker's `/mod` filter, which should list `/mode` and `/model`. The Which-key and picker tests verify both behaviours.
- **Source:** `feat/usage-context`, batch 2, T10 Resolver.

## Final review: Screening stopped a search across all changed files

- **Answer:** Discard the partial results and start a fresh review of the entire diff. Limit supplementary searches to relevant symbols and paths. Keep all required screening and checks.
- **Why:** The first review stopped when screening blocked a search that returned every line of every changed file. The Resolver confirmed that a fresh review can cover the full diff with targeted searches.
- **Source:** `feat/usage-context`, first review round, screening Resolver.

## Final review: An unmatched shell pattern interrupted the second review

- **Answer:** Discard the partial review. Repeat the entire screened review using literal paths discovered through screened searches.
- **Why:** The shell rejected a glob before the screening helper could start. The fresh review covered all 80 paths and passed screening.
- **Source:** `feat/usage-context`, second and third review attempts, screening Resolver.

## T7 F1: A finished child's log can be newer than the root snapshot

- **Answer:** Restore the root copy's Context Breakdown only for a settled copy of the same Assignment. Otherwise wait for ChildEnded.
- **Why:** The feed can disappear between reading the root and reading the child. Two calls with the same Context Fill can use different models. The snapshot test covers both a running copy and a settled earlier Assignment.
- **Source:** `feat/usage-context`, first completed review, F1 Resolver.

## T7 F2: A delayed join can replay several Assignments at once

- **Answer:** Refresh the delegation on each ChildStarted. Accept final details only when the announced Assignment number matches the folded child's.
- **Why:** Replaying the same committed lines twice skips duplicates. An earlier ChildEnded could therefore supply the wrong model until reattachment. A delayed replay test checks both end reports with identical fills.
- **Source:** `feat/usage-context`, first completed review, F2 Resolver.

## T10 F3: The open Session selector rebuilt styled rows on every frame

- **Answer:** Memoize selector rows by the children slice, selected Session, open state, theme and width. Apply focus styling when drawing.
- **Why:** The View needs the same labels and targets while focus moves. Selection, resize and live child tests exercise the selector through the terminal.
- **Source:** `feat/usage-context`, first completed review, F3 Resolver.

## T10 F4: Keys can arrive before the next frame

- **Answer:** Prepare the current page with the last viewport dimensions before navigating. Share the drawing path's focus and scroll rules.
- **Why:** Enter, Down, Enter in one frame used the folded selector's targets. The harness now verifies that those keys select the child and fold the selector.
- **Source:** `feat/usage-context`, first completed review, F4 Resolver.

## T7 F8: Joining a child now restores another Live Change

- **Answer:** Extend the Provider Pause catch-up decision from provider-rate-limits T4 and daemon B15 to include Context Breakdown.
- **Why:** A child can report usage before the Server joins. Its committed lines carry counts, while the attachment or ChildEnded supplies the live details. Early errors still reach the Transcript on reattachment.
- **Source:** `feat/usage-context`, first completed review, F8 Resolver.

## T7 F1: A child snapshot can precede a queued end for an older Assignment

- **Answer:** Supersede T7 F2's announcement check. Pair the optional Context Breakdown on ChildEnded with the ending Assignment number from the child, including on failure. Both Clients ignore an end whose report names a different Assignment from the one they folded. Keep the settled snapshot check.
- **Why:** A child snapshot can already show the next Assignment when the root still has an earlier end queued. Equal Context Fills and replayed lines cannot identify that report. The Replicas and remote store tests check the model before and after the second Assignment ends.
- **Source:** `feat/usage-context`, second completed review, F1 Resolver.

## T10 F4: SelectorProps needs an exhaustive Same comparison

- **Answer:** Destructure every selector field in Same.
- **Why:** A new input must force a decision about whether it affects the cached rows. ADR-0012 requires that check at compile time.
- **Source:** `feat/usage-context`, second completed review, F4.

## T7 F1: A failed restart can leave the child's log one Assignment behind

- **Answer:** Supersede the second review's symmetric mismatch rule. Ignore an end only when the folded Assignment is newer. If the log trails the report or lacks a delegation, stop following the child and keep its last copy. Replicas records the announced outcome. Attach details only to the matching Assignment.
- **Why:** A failed write can leave the first Assignment on disk after the root announces and ends the second. Ignoring that end leaves print and ACP waiting. The delayed follower and remote store tests replay the earlier log and check that the follow ends with the original details intact.
- **Source:** `feat/usage-context`, third completed review, F1 Resolver.

## T7 F3: The final report gained an Assignment number

- **Answer:** Send the numbered report in the optional `assignment_context` field of ChildEnded. Ignore the earlier `context_breakdown` object when reading an end.
- **Why:** The protocol gives a changed wire shape a new name so a reader can still decode the outcome. The wire tests cover both report formats and an absent field.
- **Source:** `feat/usage-context`, third completed review, F3 Resolver.

## Final review: Screening stopped a supplementary read of the wire tests

- **Answer:** Discard the partial review. Start a fresh screened review of the full diff and check every wire test hunk against the focused tests.
- **Why:** Screening blocked an optional whole-file read. The fresh review covered all eight hunks across seven files and passed 66 focused tests.
- **Source:** `feat/usage-context`, fourth completed review, screening Resolvers.

## T1 F5: Launching from home can reclassify personal Skills

- **Answer:** Skip the project directory when it resolves to the user's home directory.
- **Why:** Outside Git, launching from home scans the same directory twice. The second pass overwrites the User label with Project and loses the repository attribution.
- **Source:** `feat/usage-context`, follow-up pass, first review F5.

## T1 F6: Two project directories can share a name

- **Answer:** Use safe project-relative labels for directories with duplicate names. Keep the basename for unique names.
- **Why:** Context groups project Skills by label. Two ancestors with the same basename would share one row and one token total.
- **Source:** `feat/usage-context`, follow-up pass, first review F6.

## T3 F7: Reasoning can carry a Provider ID

- **Answer:** Include the optional reasoning `provider_id` in the byte estimate. Keep only its contribution to the count.
- **Why:** The Responses client sends the ID with the projected reasoning. Omitting its bytes understates Messages and can inflate Other.
- **Source:** `feat/usage-context`, follow-up pass, first review F7.

## T10 F9: The selector looked up the same child several times

- **Answer:** Leave the current lookup in place.
- **Why:** The View already reuses one child lookup for availability, usage and the selector label.
- **Source:** `feat/usage-context`, follow-up pass, first review F9.

## T10 F3: Selector labels do not depend on width

- **Answer:** Supersede T10 F3's inclusion of width in `SelectorProps`. Keep the children slice, selected Session, open state and theme in the selector comparison. Keep width in the body comparison.
- **Why:** Resizing changes body wrapping. The selector can reuse its styled rows across widths.
- **Source:** `feat/usage-context`, follow-up pass, second review F3.

## T7 F2: The replay test shares two helpers with the restart tests

- **Answer:** Move the queued end test into `children/restarted.rs` and keep both helpers private.
- **Why:** The restart tests already build the two Assignments and their log lines. Putting the test there keeps both helpers local to their callers.
- **Source:** `feat/usage-context`, follow-up pass, third review F2.

## T7 F1: Replaying a settled Assignment can clear its live details

- **Answer:** Keep the last folded sequence when a child settles. Resume from that sequence on ChildStarted and ignore updates while the follow is retired.
- **Why:** After a failed restart, the Server can replay the previous Assignment's exact log. Folding UsageRecorded again clears its Context Breakdown. Keeping the sequence skips those duplicate lines and lets the newer ChildEnded retire the follow.
- **Source:** `feat/usage-context`, follow-up pass, fourth review F1.

## T1 F1 and F2: Home can fall inside the project walk

- **Answer:** Supersede T1 F5. Scan the canonical home once at its place in the root-to-launch walk with User attribution. Scan it first when it falls outside the walk or project discovery fails. Count every directory when forming relative labels.
- **Why:** Skipping home lets an ancestor override a closer personal Skill, even when the closer package should block fallback. Omitting the worktree root also shortens repeated labels such as `./a/a` to `./a` when home is the root. Discovery tests cover both cases.
- **Source:** `feat/usage-context`, fifth completed review, F1 and F2 Resolver.

## T7 F3: The restart tests could compare two missing reports

- **Answer:** Keep the restart and its assertions in each test. Check the first model before replay and after retirement, compare the full retained breakdown and check the case without details separately.
- **Why:** Comparing two optional reports allowed the preservation test to pass when the first report never arrived.
- **Source:** `feat/usage-context`, fifth completed review, F3 Resolver.

## T4 CI: Reload needs an existing Workspace Root

- **Answer:** Run the reload test in the harness's temporary workspace and fail on an unexpected Provider switch.
- **Why:** Reload rebuilds tools at the Session's original Workspace Root. The fixed test path `/tmp/projects/miso` was missing on Linux, so the loop closed its Feed before reporting usage.
- **Source:** `feat/usage-context`, CI run 52772713751, T4 Resolver.
