# Autoupdate: Unattended Decisions

Decisions made while the plan was carried out without the user. They override `plan.json`.

## T1: files outside the plan

- **Answer:** `crates/core` depends on `semver`; `tests/daemon/harness.rs` can build a command for a given binary; `CONTEXT.md` defines Build. `miso --version` of a source build ends with `(source)`.
- **Why:** `Build` holds a version, the new tests need homes and a launcher, and the release workflow needs a way to see which kind it built.
- **Source:** `feat/autoupdate-clients`, batch 1

## T2: the version probe needs a bounded wait that `git_command.rs` already had

- **Answer:** Split `output_with_timeout` so that the probe shares its wait. Its signature and behaviour are unchanged. The probe also says whether the binary is a release.
- **Why:** A second copy of the wait loop would drift. Callers must not count a rebuilt source build as a newer release.
- **Source:** `feat/autoupdate-clients`, batch 1

## T3: what ends a reconnect, and documents amended early

- **Answer:** A `miso -p` that could not write its prompt at all still fails at once, since the prompt provably never arrived. Each later drop gets its own 60 seconds. The `miso -p` design, `docs/usage.md` and ADR-0015 are amended with the code instead of in T17.
- **Why:** The prompt must never be sent twice, and the documents would otherwise be wrong between pull requests.
- **Source:** `feat/autoupdate-clients`, batch 1

## T4: what an editor thread restores, and what it does while the daemon is away

- **Answer:** While the daemon is away, a thread holds prompts, option changes and approval answers and deals with them in order afterwards; a Cancel ends the held prompts unsent. It restores the Mode only over the configured one that a reload gives, and never when the Session has work to continue or logged another Mode since. Reasoning effort is not restored, and Yolo Mode and Auto Approval of a thread with no turns are off afterwards.
- **Why:** A Mode that another Client or a plan decision set since must stand, and the thread cannot see reasoning effort. Turning Yolo Mode or Auto Approval on again without the user would be unsafe. (Corrected in review round 1: a Session with turns keeps both; one without turns gets both off.)
- **Also touched:** `crates/core/src/types.rs`, `crates/agent/loop/src/root.rs`, `src/app/remote.rs`, `crates/daemon/acp/src/thread.rs` and `thread/trust.rs`, for the new `OpenStart::Empty`.
- **Source:** `feat/autoupdate-clients`, batch 1

## T5: what the drafts handover leaves out

- **Answer:** While Composer History is browsed, the set-aside draft is exported with its cursor at the end. Blank drafts are left out. The first-Session test and the glossary entry Composer Handover (`crates/ui/CONTEXT.md`) are outside the plan's files.
- **Why:** History keeps no cursor for the set-aside draft, and Down puts it at the end today.
- **Source:** `feat/autoupdate-clients`, batch 1

## T4 review: a second drop, and a Cancel in flight

- **Answer:** A thread remembers what it showed before the first drop until it is back to it, and holds the editor's input until its restore requests are answered; Stop ends that wait. A Cancel that the daemon never answered is sent again, for the turn it named if a prompt followed it. `crates/daemon/client/src/follow.rs` and `follow/prompt.rs` gain that resend.
- **Why:** A second drop could run a prompt typed in Plan Mode in Code Mode, and a Stop pressed during a restart was lost.
- **Source:** `feat/autoupdate-clients`, batch 1 review

## T6: what the relaunch holds for, and what it hands over

- **Answer:** A relaunch also waits while a submitted prompt is unanswered. The Config Prompt does not hold it. A TUI refused as too old counts the version on disk as the one tried. The handover also carries the folder a new Session opens in. The rule for what a reload loses is shared with `miso acp` in `crates/daemon/client/src/restore.rs`.
- **Why:** A submitted prompt's text is still in the draft until it is accepted, so it would come back unsent and could be sent twice. The design names only questions, approvals and plan reviews. A refusal does not say the daemon's version. The printed command must work from any folder.
- **Also touched:** `realm.rs`, `realm/crash.rs`, `crates/ui/app/Cargo.toml`, `src/app/remote/tests.rs`, for wiring.
- **Source:** `feat/autoupdate-clients`, batch 2

## T4 second review: prompts typed in a Mode that cannot be restored, and a Stop sent twice

- **Answer:** When the Mode or Model a thread showed cannot be restored, the prompts held while the daemon was away end with an error that says they were not sent. Other held input stays, and later prompts are sent. A Cancel is resent under the id it already had, in `miso acp` and `miso -p`, so the daemon acts on it once. If the turn it named no longer exists and no prompt followed, it names the latest turn.
- **Why:** The daemon ends its own cut-off work when its Mode is gone, because another Mode may offer tools it was not to have (`resume.rs`). Under a new id, a Cancel that had already been applied could stop the prompt typed after it.
- **Changes to the ACP contract:** "Held input is handled in order" now has this exception (`docs/specs/2026-12-16-miso-acp/design.md`).
- **Source:** `feat/autoupdate-clients`, batch 1 second review; Resolver

## T6 review: what counts as a handover, and when a relaunch is refused

- **Answer:** A handover file must carry a marker and the writer's version; any other file is left untouched. The probe before a relaunch runs `--relaunched probe --version`, so a binary that lacks the option is refused, and it waits up to 30 seconds. A TUI refused as too old does not relaunch onto an older binary either. Text already put back from a stopped prompt is handed over as such, so it does not come back twice. A Session that no longer exists is replaced by a new one that holds the drafts. An unreadable handover is named in a notice and kept. When the daemon is from another miso, that warning stands instead of the restart notice.
- **Accepted:** A prompt whose reply was lost in the drop is handed over as a draft, and the notice says that it may already have been sent. Session turns carry no submission id, so it cannot be told reliably.
- **Why:** The worst outcomes are losing unsent text and sending a prompt twice.
- **Source:** `feat/autoupdate-clients`, batch 2 review

## PR 1 review, round 1: when a held editor prompt is sent

- **Answer:** A prompt held while the daemon is away is sent only once every restore or pick of a Mode or Model ahead of it is accepted, and only into the Mode and Model the editor showed or picked. Otherwise it ends unsent, with an error that names what changed. This also covers a Mode or Model that another Client changed meanwhile. Prompts are not refused at once when a pick is held, because a pick can wait for MCP servers to connect.
- **Why:** A prompt could run in a more permissive Mode, or on another provider, than the user had chosen.
- **Contract:** An ACP editor can now see `session/prompt` fail after a restart in these cases.
- **Source:** `feat/autoupdate-clients`, review round 1 (findings F3, F4, F5)

## PR 1 review, round 1: Auto Approval of an editor thread with no turns

- **Answer:** It is off after a restart, even if it was on or is the saved default. A TUI with no turns still takes the saved default and shows its badge.
- **Why:** Otherwise a thread whose Auto Approval was off could come back with it on and run a held prompt.
- **Source:** `feat/autoupdate-clients`, review round 1 (F2)

## PR 1 review, round 1: reconnecting from the Workspace Root

- **Answer:** `miso -p`, `miso acp` and the TUI resume a Session from its Workspace Root, not from the folder they were started in. In a takeover the TUI still uses the folder it was started in.
- **Why:** A run started in a folder inside its Workspace Root was not found again after a restart if that folder had become a git repository of its own, and `-p` did not warn that the prompt may still run.
- **Limit:** If the Workspace Root itself becomes a repository, such as a plain folder after `git init`, the Session is still not found, as before this work (`miso-jbx7`). (Corrected in review round 2.)
- **Source:** `feat/autoupdate-clients`, review round 1 (F1)

## PR 1 review, round 1: a lost approval answer

- **Answer:** An approval or question whose answer may have been lost with the connection is asked again if it still waits.
- **Why:** Otherwise the call waits with nothing to answer. This was so before, but threads now survive more drops.
- **Source:** `feat/autoupdate-clients`, review round 1 (F6)

## PR 1 follow-up pass: left as they are

- **One thread for each reconnect attempt** (F28): without it a hung daemon delays giving up by about 40 seconds past the promised 60.
- **The check against relaunching twice for a refusal** (F27): the only guard if a binary reports another version than it runs as.
- **"May still run" for a prompt that was taken back before it started** (F14): the warning errs on the safe side.
- **The test that pins 60 seconds** (F38): it records the spec's number.
- **A symlinked install moved while a TUI is open** (F13): the path is resolved at the start by design.
- **The herdr pane status after a failed takeover** (F10, in part): cosmetic.
- **A takeover whose start folder became a repository** (F1, in part): rare, the drafts are kept and the notice says so. Filed as an issue.
- **Source:** `feat/autoupdate-clients`, follow-up pass

## PR 1 review, round 2: a Session that `/clear` started

- **Answer:** The TUI uses a Workspace Root only for the Session it was told it for. A Session that `/clear` or a plan build started is resumed from the folder the TUI was started in, as before round 1.
- **Why:** The daemon does not say where such a Session is. A plan build keeps the old root, but the client is told the same as for a `/clear` and cannot tell them apart. After `git init` in the start folder and `/clear`, the old root belongs to another project, so the reconnect failed and the TUI was lost.
- **Limit:** If the start folder becomes a repository after the `/clear` or the plan build, the Session is not found, as before this work.
- **Source:** `feat/autoupdate-clients`, review round 2 (R2R-1)

## PR 1 review, round 2: a Stop while a Mode or Model is awaited

- **Answer:** A Stop gives up the restore or pick that is waited for. A prompt sent after it runs in the Mode and Model the thread then has, even if the daemon refuses what was given up. Picks still held are waited for as before.
- **Why:** Stop is the way out of a reply that never comes, and the editor shows the Mode and Model the thread has.
- **Source:** `feat/autoupdate-clients`, review round 2 (R2A-1)

## PR 1 review, round 2: left as they are

- **A Session whose loop fails on a live connection** (R2A-3): an editor thread opens it again in the configured Mode, and shows that Mode. Older than this work, and a daemon that stops does not cause it.
- **A reconnect in the moment between a Mode being logged and shown** (handoff, `restore.rs`): at worst a held prompt ends with an error. It never runs in another Mode.
- **Filed as issues:** a test of a held prompt over a restart mid-answer on the real binary (R2B-1; a scratch version passed), and splitting `recover.rs` (R2C-4).
- **Source:** `feat/autoupdate-clients`, review round 2

## Merge of main: a `miso -p` run ends on `miso stop`

- **Answer:** When the user stops the daemon with `miso stop`, a run that uses it fails with exit code 1, says if its prompt may still run, and does not connect again. After a crash, `/restart` or `miso restart` it reconnects as before.
- **Why:** Main's rule is that nothing starts a stopped daemon until the user sends something. A run has no next prompt, and reconnecting would restart the work the user just stopped.
- **Source:** `feat/autoupdate-clients`, merge of main (7ab7a160)

## Merge of main: a wake is a reconnect

- **Answer:** A prompt that wakes a stopped daemon goes through the same steps as a reconnect: the Mode, and the Model of a Session with no turns, are asked for before the prompt is sent, and a terminal moves to a newer build. An editor thread with no turns wakes under its own id, where main gave it a new one.
- **Why:** A wake that forgot Plan Mode would let the model change files. Two sets of rules for connecting again would drift.
- **Source:** `feat/autoupdate-clients`, merge of main (7ab7a160)

## Merge of main: one waiting state in an editor thread

- **Answer:** A thread whose daemon the user stopped is a thread that is away and waits for the editor, not for the daemon. Its next prompt starts the same 60-second wait as a drop. If that fails, the prompt ends with the reason and the thread stays stopped. Main's own wake, which blocked the thread while it connected, is removed.
- **Why:** Stop and a second drop already work in that wait.
- **Source:** `feat/autoupdate-clients`, merge of main (7ab7a160)

## Merge of main: no relaunch while the daemon is stopped

- **Answer:** A terminal that is about to move to a new build waits while the daemon is stopped, and moves once the next prompt has been answered. A terminal that is refused as too old when it wakes the daemon moves if the binary on disk is newer; if not, it stays stopped and keeps the draft.
- **Why:** The new process connects when it starts, which would start the daemon the user stopped.
- **Source:** `feat/autoupdate-clients`, merge of main (7ab7a160)

## Merge of main: a stop while a client is connecting

- **Answer:** A client that is connecting when the user stops the daemon does not start it again. A terminal shows `daemon stopped` and an editor thread waits, both for the next prompt. A `miso -p` run that is connecting again ends with exit code 1; one that is only starting runs in its own process. A `miso`, `miso start` or `miso restart` that is only starting ends with "the daemon was stopped".
- **Why:** Only the user starts a stopped daemon. Such a client used to miss the notice, take the closed connection for a restart and start the daemon.
- **Limit:** A client with no connection at that moment, as between two attempts, does not hear the notice and may still start the daemon. `miso stop` notices that and says to quit that miso first.
- **Source:** `feat/autoupdate-clients`, merge of main (7ab7a160) and review round 4 (R4A-2)

## Merge of main: one path for starting a daemon

- **Answer:** `miso start`, `miso restart` and `miso auth` also start the daemon from the recorded path of the binary.
- **Why:** The path the system reports can be wrong once the file has been replaced.
- **Source:** `feat/autoupdate-clients`, merge of main (7ab7a160)

## Merge of main: changes to the plan

- **Answer:** The daemon no longer has a one-second tick, so Self-Update gets its own timer. An update stops the daemon without telling clients, as `/restart` does. `miso stop` wins over an update that waits. `/update` and its prompt do nothing while the daemon is stopped. `miso update` names `miso restart`.
- **Why:** Main removed the idle exit and added the daemon commands.
- **Source:** `feat/autoupdate-clients`, merge of main (7ab7a160)

## PR 1 review, round 4: a message written in a Mode or on a Model that changed

- **Answer:** A message that wakes the daemon from a terminal is not sent if the Session then has another Mode or model than the terminal showed. The draft stays, the terminal says which of the two changed, and sending it again uses the new one. This holds for every message, also `/plan <task>`. An editor prompt already ended with an error in this case.
- **Why:** Two terminals show Plan Mode, the daemon is stopped, and one of them wakes it and switches to Code Mode. A message from the other then ran with write tools. The same happened when the Mode had been deleted, or when cut-off work went on in another Mode.
- **Limit:** Only the Mode and the model are compared, not Yolo Mode or Auto Approval.
- **Source:** `feat/autoupdate-clients`, review round 4 (R4T-1)

## PR 1 review, round 4: a Stop while an editor thread wakes

- **Answer:** A Cancel from the editor is also sent when the Session only has work that the daemon is about to continue.
- **Why:** The daemon shows such work before it starts it. The thread saw nothing running and dropped the Cancel, and the stopped work then ran. A Cancel that finds nothing to stop changes nothing.
- **Source:** `feat/autoupdate-clients`, review round 4 (R4A-1)

## PR 1 review, round 4: left as it is

- **A message refused although the Mode is the same:** another client logged another Mode meanwhile, and the Session is about to open in the configured Mode, which is the one shown. The draft stays and sending it again works.
- **A wake that restores a Model of another provider** (R4T-2): the daemon may refuse the message because the switch is still in progress. The draft stays and sending it again works. This happens only in a Session with no turns, and waiting for the switch would need a second waiting state in the terminal.
- **Source:** `feat/autoupdate-clients`, review round 4

## Merge of main with ACP Sessions (ADR-0027)

- **A Model is never restored across runtimes.** Picking a Model of another runtime opens another
  Session, and a Session with no turns has no log, so a restore could silently move the Client away
  from the Session it shows. Such a Session reopens on the configured Model; a held prompt then
  counts as written under another Model and stays a draft.
- **`OpenStart::Empty` starts the default agent as `New` does.** Nothing is stored to reopen.
- **An ACP agent's turn holds the update restart.** Miso cannot continue that turn after a restart
  (ADR-0027) and cannot see whether the agent is running a command, so the whole turn counts, also
  while it waits for a permission.
