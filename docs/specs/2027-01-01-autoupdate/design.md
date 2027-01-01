# Autoupdate

## Problem

- Someone who installed Miso with the install script gets a new version only by running the script again. Nothing tells them that a release exists.
- After a manual update, the open TUI and the Daemon stay on the old version. `/restart` replaces only the Daemon.
- Restart Continuation now lets cut-off work go on after a restart, so moving to a new version can be nearly invisible.

## Scope

**In scope:** checking for a release, installing it, moving the Daemon and every open TUI onto it, the `update` setting, `/update`, `miso update`, and Clients that survive a Daemon restart.

**Out of scope:** code signing, Homebrew, release channels, pinning a version, rollback, and release notes in the TUI.

**Done separately:** `MIN_SUPPORTED` is 0.2.0 on `main` (`miso-e82n`).

## User Stories

All are *must*.

- **US-1 Stay current without effort.** As a user with `update = "auto"`, I want releases installed and switched to for me, so that I never think about versions.
  - Given a newer release, when the daily check finds it, then Miso downloads, verifies and installs it with no prompt.
  - Given an installed release, when no command is running in any Session, then the Daemon restarts on it and every open TUI relaunches into the same Session.
  - Work that was mid-answer continues. No shell, MCP, write or edit call is killed, except one that starts in the instant of the restart; the model is told that one was interrupted.
  - A one-line notice says `Updated to miso 0.3.0`.
- **US-2 Be asked first.** As a user who never set `update`, I want to choose, so that nothing changes without my consent.
  - Given a newer release, when a TUI starts, then a prompt offers **Update**, **Always update automatically** and **Skip this version**. Esc asks again at the next launch.
  - Given a release found while the TUI is open, then only a notice shows. Nothing takes the keyboard.
  - Nothing is downloaded before the user agrees. After that it goes as in US-1.
  - Skipping covers that version only. The next release asks again.
- **US-3 Turn it off.** As a user with `update = "off"`, I want no update requests, unless I run `miso update` or `/update`.
- **US-4 Update on demand.** As a user, I want `miso update` in a shell and `/update` in the TUI to check now, whatever the setting, and to say so when Miso is up to date.
- **US-5 Never lose what I was writing.** As a TUI user, I want a relaunch, by an update or by `/restart`, to keep my unsent drafts (those to Subagents included), the cursor and the Composer History.
  - The Mode stays as it was. A Session with no turns also keeps its Model.
  - Open panels close and the transcript returns to the bottom. An open question, approval or plan review delays the relaunch until it closes, unless the Daemon refuses the TUI as too old.
  - If the relaunched TUI cannot start, the drafts stay on disk and Miso prints the command that restores them.
- **US-6 Never break an install.** As a user, I want an update to work fully or change nothing.
  - A download that fails its checksum, or whose binary does not run, changes nothing.
  - A crash at any point leaves the old binary or the new one, never part of one.
  - If Miso cannot write to its own folder, it says so and how to update. It never asks for `sudo`.
  - A source build never checks or updates, and `miso update` says why.
- **US-7 Scripts and editors carry on.** As a user of `miso -p` or `miso acp`, I want my run to survive a Daemon restart.
  - When the Daemon goes away, they reconnect, retrying for up to 60 seconds, and continue.
  - They fail only if the Daemon does not come back or no longer supports their version, or the user stopped it with `miso stop`: then `-p` fails, and an editor thread waits for the next prompt.

## Constraints

- ADR-0015: a stop is a crash, with one recovery path. Its rule that upgrades are explicit is amended here.
- ADR-0006: the published GitHub Release is the only source of binaries, and the committed version is not bumped per release.
- ADR-0003: 1,000 lines per file. `sessions.rs` (961) and `config.rs` (974) are almost full.
- ADR-0025: library crates never read the build identity. The binary passes it in.
- Binaries are not signed.

## Context

### Research

| Concern | Existing solution | Decision | Current requirement |
|---|---|---|---|
| Latest version | `releases/latest` redirects to the published tag, never to a draft | reuse | US-1, US-2, US-4 |
| Daily check | models.dev refresh, `crates/core/src/model_catalog/fetch.rs`, which runs only at Daemon start | modify: same pattern, with a timer | US-1, US-2 |
| Download and checksum | `reqwest` and `sha2`; a `.sha256` file per archive in `release.yml` | reuse | US-6 |
| Unpacking | `flate2` only indirectly, no `tar` | new: `tar` and `flate2` | US-6 |
| Atomic replacement | `write_atomically`, `crates/core/src/fs_private.rs`, which writes mode 0600 | modify: an executable file | US-6 |
| One install at a time | `flock_exclusive`, same file | reuse | US-6 |
| Release or source build | none; both report a version and a commit | new: marker set in `release.yml` | US-6 |
| Is a command running | `Session::is_executing`, `crates/core/src/types/executing.rs`, which also counts a streaming answer | new: a narrower question beside it | US-1 |
| Reading every live Session | `SessionRegistry` holds a `FeedHandle` per root, and it holds its children's | reuse | US-1 |
| Stopping the Daemon | `Stop::Signal` and `cut_off`, `crates/daemon/server/src/process.rs` | reuse | US-1 |
| Continuing work | the wake pass and Restart Continuation | reuse | US-1 |
| Giving up and taking back the terminal | `suspend` and `resume`, `crates/ui/app/src/realm/terminal.rs`, used for the plan editor | reuse | US-5 |
| Keeping drafts | `ComposerStore`, in memory only | new: a handover file | US-5 |
| A prompt with no tool call | Trust Prompt, `crates/ui/views/src/trust_prompt.rs` | reuse the pattern | US-2 |
| Enum setting with a `/config` row | `verbosity` | reuse the pattern | US-1 to US-3 |
| Following a Session again after a drop | `Follow::resnapshot_of`, used by `miso acp` | reuse in `-p` | US-7 |

### Gotchas

- **Source builds look old.** `main` keeps a committed version (now `0.2.0`) that rises only with `MIN_SUPPORTED` (ADR-0006), so comparing versions alone would replace a developer's own build. The commit in the build id does not help: release builds have one too.
- **The executable's own path.** `DetachedDaemon` calls `current_exe()` when it launches. On Linux that can read `miso (deleted)` once the file has been replaced.
- **Exec is new to Miso.** Nothing replaces its own process today.
- **A Deliberate Stop is not a restart.** `miso stop` tells every Client, and none starts a Daemon again until the user sends something. An update must stop as a plain `shutdown` does, without that notice. The Daemon no longer exits when idle, so it has no tick of its own to reuse.
- **`miso -p` fails on any disconnect** (`crates/daemon/print/src/run.rs`). Its answer is printed only at the end, so a reconnect has no partial output to repair.
- **An editor thread with no turns cannot be reopened** after a restart, because it has no log (`crates/daemon/acp/src/thread/recover.rs`).
- **A drop plus a raised `MIN_SUPPORTED`** gives the old TUI `ClientTooOld` on reconnect. It must relaunch then, not quit.
- **The limit of five restarts without progress is safe.** An update adds at most one to a running turn's count, and a finished answer resets it.
- **`claude-agent` is covered.** Claude's tool calls wait for Miso to run them.

## Architecture

```
Daemon: daily check ─► available ─► (auto, or the user agrees) ─► install
                                                                    │
      no command running (looked at each second) ◄─ installed ◄─────┘
                    │
      stop as /restart does, then exec the new binary as `miso daemon`
                    │
Clients reconnect ─► a TUI sees another build ─► relaunches itself
```

The Daemon owns updates: there is one per user, and only it knows what every Session is running.

### Units

| Unit | One job | IO |
|---|---|---|
| `crates/daemon/server/src/update/release.rs` | Find the latest version, download, verify and swap | network, disk |
| `crates/daemon/server/src/update.rs` | Hold the Self-Update's state and decide the next step | timer only |
| `Session::is_running_command` in `miso-core` | Say whether a restart would kill or lose something | none |
| `crates/ui/app/src/realm/relaunch.rs` | Hand over the drafts and the terminal, then exec | disk, terminal |
| `crates/ui/views/src/update_prompt.rs` | The `ask` prompt, on the shared `PromptPanel` | none |
| `src/update.rs` | `miso update` | yes |

`miso update` uses `release.rs` directly, so it works with no Daemon or an old one. An in-process Server hosted by `miso -p` runs no Self-Update.

### Domain model

- **Self-Update** (new term): Miso replacing its own binary with a newer release and moving onto it. The plain word "update" already means a change to a Session in the Protocol, so types use the full term.
- **Build** is `Source` or `Release { version, target, exe }`. The binary makes it once at startup and passes it in. The target comes from `MISO_RELEASE_TARGET`, which only `release.yml` sets at compile time; its presence is the release marker. `exe` is recorded then, with symlinks resolved, and replaces every later `current_exe()`, for source builds too.
- **Self-Update state** is one of `Current`, `Available(version)`, `Installing(version)`, `Installed(version)` and `Failed(version, reason)`.

Business logic is the state's transitions and `is_running_command`, both pure. Untrusted input is parsed once at the edge: the redirect into a semver version, the archive into one file whose checksum matched, and the two stored files into their types.

### Rules

- **Check.** The Daemon checks when it starts, if the last check is more than 24 hours old, and then daily. A release it already knows of is announced first, so a TUI that starts the Daemon asks about it. It does nothing for a source build or with `off`. A failed check is logged and retried at the next daily check.
- **Newer only.** A release counts only if its version is higher than the running build's and than one already installed.
- **Install.** Take the lock. Download the archive and checksum of that exact version. Check the SHA-256. Unpack only the `miso` entry, with a size limit, into a temporary file beside the installed binary. Make it executable and sync it. Run it with `--version` and require the expected version. Rename it into place.
- **What blocks a restart.** A tool call that is running or under automated review, a `!` command, or a prompt that is still being accepted, in any root or Subagent; and any turn of an ACP agent, which cannot be continued. Waiting approvals, questions, plan reviews and streaming answers do not.
- **When.** Once a release is installed, the Daemon looks once a second, on a timer of the Self-Update task, and restarts the first time nothing blocks. A `miso stop` meanwhile wins: the Daemon exits without an exec, and the next one to start is the new build. A command that starts between the look and the stop is treated as in any restart. The setting decides only whether to install: an installed release is always moved onto.
- **Replaced by something else.** Each `check`, and the daily check, first runs the Daemon's own binary on disk with `--version`. If it is a newer release, for example after the install script ran, it counts as installed and nothing is downloaded. Under the install lock the same look leaves an equal or newer binary alone.
- **Daemon restart.** It stops exactly as for a plain `shutdown`, with no notice to Clients: saving ends and process groups are killed. Then it execs the installed binary as `miso daemon`. Exec closes the instance lock, and the new Daemon takes it. If exec fails, the process exits and the next Client starts a Daemon, as today.
- **TUI relaunch.** When its connection has dropped and the Daemon it reaches is another build (version or commit), or refuses it as too old, the TUI relaunches. The same holds when a prompt wakes a Daemon the user stopped. It does so at most once per Daemon build, so two installs on one machine cannot loop; after that, today's notice or error applies. `/restart` needs no rule of its own, and it also picks up a rebuilt source build. The relaunch waits while a question, approval or plan review is shown, because text typed there is not a draft. It also waits while a prompt is not answered, and while the Daemon is stopped, because a relaunch would start it. A TUI refused as too old does not wait and loses that text; if its binary on disk is still the same version, it does not relaunch, and today's error applies. One refused when it woke the Daemon stays stopped, and a later prompt tries again.
- **Mode.** A reloaded Session opens in the configured Mode, so a TUI or editor sets the Mode it was showing after it reconnects, wakes a stopped Daemon or relaunches, and the Model too if the Session has no turns. A prompt that wakes the Daemon is not sent if the Session has another Mode or Model all the same: a TUI keeps the draft. `--resume` still uses the configured Mode.
- **Handover.** Input stops being read and keys already read are applied. The handover file is written, the terminal is suspended and the TUI execs its recorded path. If the file cannot be written, it does not relaunch. If exec fails, it takes the terminal back, deletes the file and shows the reason. The new process deletes the file only once the drafts are in the Composer. If it cannot start, it keeps the file and prints the error and `<miso> --relaunched <path>`, naming the binary as it was run.
- **First answer wins.** With several TUIs open, the first answer to the prompt decides, and the others close theirs.
- **Reconnecting `-p` and `acp`.** They retry for 60 seconds, starting a Daemon if none is listening, and resume the same Session. They never send a prompt again. If the new Snapshot does not show the prompt, `-p` fails and says that it may still run. `-p` with an in-process Server has nothing to reconnect to. Ctrl-C still ends the wait. After `miso stop`, `-p` does not reconnect: it fails, and says if the prompt may still run.
- **Empty Sessions.** An editor thread with no turns is reopened as an empty Session under its old id.

### Existing modules that grow

| Module | Lines | Gains |
|---|---|---|
| `crates/daemon/server/src/process.rs` | 306 | The Self-Update task and a stop that replaces the process |
| `crates/daemon/server/src/sessions.rs` | 985 | One method: is any Session running a command |
| `crates/daemon/server/src/server.rs` | 650 | The `update` call and the status notification |
| `crates/core/src/config.rs` | 974 | One field; the type has its own file |
| `crates/ui/store/src/agent/remote.rs` | 810 | The Self-Update state, and reporting another build after a reconnect or a wake |
| `crates/ui/store/src/composer.rs` | | Export and import of drafts and history |
| `crates/daemon/print/src/run.rs` | 422 | Reconnecting, in a submodule |
| `crates/daemon/acp/src/thread/recover.rs` | 225 | The 60-second wait, and reopening an empty thread |
| `crates/daemon/client/src/client.rs` | 480 | The launcher takes the recorded path |
| `.github/workflows/release.yml` | | `MISO_RELEASE_TARGET` on the build step |

### Testing seams

- **`release.rs`:** a mock HTTP server and a temporary folder. Cover a bad checksum, a binary that does not run, an unwritable folder, a symlinked install and a crash before the rename.
- **`update.rs`:** pure transitions, with the clock and the installer faked.
- **`is_running_command`:** Sessions built from events.
- **Restart and relaunch:** the real binary in temporary home folders, with the TUI in a pseudo-terminal, as Restart Continuation was tested.
- **`-p` and `acp`:** their existing fake Daemons, which drop the connection and come back.

## API Design

### Setting

```toml
update = "ask"   # auto | ask (default) | off
```

It has a `/config` row and no environment variable.

### Protocol

| Message | Direction | Content |
|---|---|---|
| `update/status` | Daemon to every Client, after the connection's first `attach` is answered and on each change | `current`, `available{version}`, `installing{version}`, `installed{version}`, `failed{version, reason}` |
| `update` | Client to Daemon | `check`, `install` or `skip{version}`. `miso update` sends `check` after installing |

- The status waits for `attach` because a Client drops notifications while it waits for the answers to `open` and `attach`.
- "Always update automatically" sends the existing settings action and nothing else. The Daemon saves `update = "auto"` itself, whatever the Session runs on, and turning `auto` on installs the release on offer. If the save fails, nothing installs and the TUI shows the reason.
- `open` gains a start that reopens an empty Session under a given id. An older Daemon refuses it, and the editor thread then ends as today.
- These are additions. An older Client ignores the notification and an older Daemon answers `method not found`, so they do not raise `MIN_SUPPORTED`.

### Command line

`miso update` takes no options. It works with an invalid `miso.toml`, so that a fixed release can be installed.

| Result | Output | Exit code |
|---|---|---|
| Updated | `Updated miso 0.2.0 to 0.3.0`, and `The daemon switches when no command is running` if one runs | 0 |
| Updated, but the running Daemon predates `update` | The same first line, and `Run miso restart to switch` | 0 |
| Already current | `miso 0.3.0 is the latest version` | 0 |
| Source build | `This miso was built from source; update it the way you built it` | 1 |
| Unwritable folder, offline or bad checksum | The reason, and the installer command where that would help | 1 |

A hidden `--relaunched <path>` names the handover file. An environment variable would leak into the shells that Miso starts.

### Notices

- `miso 0.3.0 is available · /update`
- `miso 0.3.0 is installed and starts when no command is running · /restart to switch now`
- `Updated to miso 0.3.0`
- `Could not update to miso 0.3.0: <reason>`, once per version

`/update` checks, then opens the prompt if there is a newer release, whatever was skipped.

### Network

A check is one request to `https://github.com/martinffx/miso/releases/latest`, reading the redirect and not following it. An install makes two more, for the archive and its checksum. They carry no identifiers, and the User-Agent is `miso`.

## Data Model

Both files are private (0600).

| File | Content | Lifetime |
|---|---|---|
| `update.json` in the state directory | Time of the last check, latest version, skipped version | Kept. Unreadable counts as empty |
| `relaunch-<uuid>.json` in the runtime directory | Session to reopen (or a new one), every draft with its cursor and kind, Composer History, Mode, Model, verbosity, theme, the old version, and the Daemon build already tried | Deleted once its drafts are in the Composer. Unreadable is logged, and the TUI starts without drafts |

No migrations now. The Session format does not change. From here on, a release that changes a config key ships a built-in migration, kept for good, that backs up `miso.toml` and keeps its comments; the code comes with the first such change. An update therefore goes straight to the latest release, however many it skips. v0.1.0 cannot update itself, so its users run the installer once more.

### Documents to amend when this is built

- ADR-0015: an update may restart the Daemon without the user asking, and the Daemon may start its own successor.
- ADR-0006: the release marker, the updater and the config migration rule.
- `docs/specs/2026-12-27-miso-print/design.md`: its "Lost Daemon" rule.
- The owning `CONTEXT.md` (Self-Update), `README.md` and `docs/usage.md`, which says what the check sends.

## Trade-offs

| Alternative | Why not |
|---|---|
| Each TUI owns updates | They would have to coordinate, and editor-only users would never update |
| Update only at launch | Long-running TUIs and Daemons stay old |
| Restart only when fully idle | Long agent runs would delay an update for hours |
| A Client starts the new Daemon, as `/restart` does | With no Client open, cut-off work would wait until someone opened Miso |
| The GitHub API | It needs JSON parsing and has a rate limit; the redirect gives the same answer |
| The system `tar` | Small containers may lack it, and reading one entry is safer |
| A separate update crate | Only the Daemon and `miso update` use it |

### Known limitations

- **Trust.** The checksum comes from the same release as the binary. It catches a corrupt download, not a compromised GitHub account. With `auto`, such a release would install by itself.
- **Cost.** A restart mid-answer pays for that answer's tokens twice, and its text starts over.
- **Environment.** Work that continues before a TUI reconnects uses the login shell's environment, without what the user set by hand in a terminal. `/restart` already does this; updates make it more common.
- **MCP.** Servers restart with the Daemon and lose what they hold in memory.
- **Old `-p` and editor processes** fail after a release that raises `MIN_SUPPORTED`.
- **Busy Daemons.** If commands overlap all day across Sessions, the switch waits. `/restart` forces it.
- **Keys during a relaunch.** One pressed in those few milliseconds may be lost or briefly visible.
- **Ctrl-C during a relaunch.** In the short window while the new miso connects, it ends miso without naming the drafts' file; the file is kept.
- **Invalid config.** `--version` does not read `miso.toml`. If that file is invalid when the Daemon restarts, no Daemon starts until it is fixed or a fixed release is installed with `miso update`.
- **No rollback.** Going back means installing an older release by hand.

### Prove early

The Daemon and the TUI each replacing themselves by exec, on macOS and Linux. The design rests on it.

## Open Questions

None that block planning.
