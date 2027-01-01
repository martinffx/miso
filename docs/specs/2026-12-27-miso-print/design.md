# `miso -p`: One Prompt Without the TUI

## Problem

- Miso can only be prompted through the TUI or an ACP editor, so it can't be used in a shell one-liner or a pipe.
- Terminal users and script authors have this problem. Today they open the TUI and copy text in and out.

## Scope

**In scope:** one prompt per run, piped input, a plain-text answer on stdout, activity on stderr, `--continue`, `--resume` and `--yolo`, and running without a Daemon.

**Out of scope:** JSON or streamed output, `--model` and `--mode` flags, timeouts and turn limits, approving calls in the terminal, locking `auth.json`.

## User Stories

All are *must* unless marked.

- **US-1 Ask from the shell.** As a terminal user, I want one prompt answered without the TUI, so that I can use Miso in one-liners.
  - Given a login, when I run `miso -p "solve pi"`, then the answer is printed to stdout as plain text and the exit code is 0, once everything has settled, Subagents included.
  - The answer is the text after the last tool call of the final Assistant Turn. If there is none, stderr says so and the exit code is 1.
  - The alternate screen is never used, so all output stays in scrollback.
- **US-2 Pipe text in.** As a script author, I want to pipe text alongside my prompt, so that Miso can work on another command's output.
  - `git diff | miso -p "review this"` sends the prompt, then the diff exactly as written. `@` and `/` in the diff do nothing.
  - Input over 256 KiB or not UTF-8 exits 1 with the reason and sends nothing. Empty input counts as no piped text.
  - `@path` and Skills work in the prompt itself. Built-ins such as `/clear` are refused.
- **US-3 Pipe the answer out.** As a script author, I want stdout to hold only the answer, so that the next command can use it.
  - Tool calls, text between them, denied calls and errors go to stderr.
  - On success, stderr ends with the `miso --resume <uuid>` command.
- **US-4 Never wait for a person.** As a script author, I want runs to finish unattended.
  - A call that would wait for approval is denied, Subagents' calls included, and named on stderr. The model carries on, and denials alone do not change the exit code.
  - Permission Rules, Auto Approval and Yolo Mode still let calls through.
  - Questions are declined.
  - An undecided folder stays untrusted and an unanswered `.mcp.json` starts nothing. Neither answer is saved.
- **US-5 Follow up.** As a terminal user, I want to continue a run.
  - Each run starts a new saved Session unless `--continue` or `--resume <uuid>` is given. `--yolo` also works.
  - If the opened Session is already working or waiting on someone, `-p` exits 1 and submits nothing.
- **US-6 Leave no Daemon behind.** As a user, I want `-p` to clean up after itself.
  - With no Daemon running, none is started, and no Miso process or MCP server remains after exit.
  - With one running, `-p` uses it and leaves it running.
- **US-7 Stop and fail clearly.** As a script author, I want reliable exit codes.
  - Ctrl-C cancels the work, Subagents included, and exits 130. A second Ctrl-C exits at once.
  - A failed model call, missing login or a lost Daemon that does not come back exits 1 with the reason on stderr and nothing on stdout.
- **US-8 Closed pipes (should).** When stdout closes early, as with `| head -1`, the run ends quietly without a crash report.

## Constraints

- ADR-0015: Clients use the Protocol, share no memory, and the first decision wins. This spec amends it to allow in-process hosting for `-p` only.
- ADR-0003: input is parsed once, at the edge.
- ADR-0025: crate boundaries enforce the layers.
- A running Daemon must stay the only process that refreshes a ChatGPT login. A separate refresh makes the Daemon's next one fail (`crates/provider/http/src/auth/openai_oauth.rs`, `ensure_still_logged_in`).

## Context

Every launch except `miso auth` and `miso daemon` is a Client of the Daemon, which keeps turns running after a Client exits. `miso acp` already drives Sessions without a UI, but its rules are private to its crate.

| Concern | Existing solution | Decision | Current requirement |
|---|---|---|---|
| `-p` flag | `Cli`, `Command` (`src/cli.rs`) | modify | US-1, US-5 |
| Open and attach | `Client::open_session` | modify: connect without launching, or over a given stream | US-6 |
| Wait for updates | `Client::split`, `Receiving::recv` | reuse | No frame loop |
| When a prompt has ended | `PromptCalls`, `Replicas` (`crates/daemon/acp/src/`) | modify: move to `miso-client` | US-1, US-7 |
| Calls waiting on the user | `Waiting::approvals` (`crates/daemon/acp/src/requests.rs`) | modify: move to `miso-client` | US-4 |
| Deny and decline | `Decision::Deny`, `QuestionReply::Declined` | reuse | US-4 |
| Recognise built-ins | `recognize` (`miso-core`) | reuse | US-2 |
| Stop work | `Action::Cancel` on the root, which also stops Subagents | reuse | US-7 |
| Serve one Client in process | `Server::serve` accepts any byte stream | reuse | US-6 |
| Build the Host | `run_foreground` (`crates/daemon/server/src/process.rs`) | modify: share the setup | US-6 |
| Literal piped text | none | new | US-2 |

**Gotchas**

- The Agent reads any `@word` after whitespace as a File Reference, and one failed reference rejects the whole prompt. Every diff contains `@@` lines.
- Prompts are capped at 32,000 characters.
- With Auto Approval on, a call is briefly committed as waiting before its Review starts. The shared query already skips it.
- A Session can look settled for a moment between two commits. The ACP rules handle each case.
- Opening a stored Session with a queued or cut-off turn starts that work again. With no Daemon, `-p` therefore refuses such a Session without opening it.
- Without a Client that supports plan reviews, `request_approval` fails with `unsupported` and the model carries on. If a TUI is attached to the same Session, the review appears there. `-p` does not wait for it: it fails with the `miso --resume <uuid>` line and leaves the work running.

## Architecture

```
src/main.rs: reads the prompt and stdin, picks a connection, maps the exit code
   ├─ Daemon running → its socket ─────────────────┐
   └─ none → Server inside this process ─ in-memory ┤
                                                    ▼
                              miso-print: run loop ─ stdout / stderr
                                      │
                           miso-client: follow a Session
```

| Unit | One job | IO |
|---|---|---|
| `miso-client` `follow` (from `miso-acp`) | Fold updates, find calls waiting on the user, decide when a prompt has ended | none |
| `miso-print` `run` | Own the connection: submit, deny, decline, cancel, print | yes |
| `miso-print` `activity` | From the Session and what was already printed, give the next stderr lines | none |
| `miso-print` `answer` | Pick the final answer from a settled Session | none |
| `miso-daemon` `hosted` | Run the Server in this process for one Client, then shut it down | yes |

`miso-print` lives in `crates/daemon/print` and depends only on `miso-core` and `miso-client` among Miso crates. `src/` joins it to `hosted`.

### Domain model

**Piped Text** (new term, root `CONTEXT.md`): literal text sent with a prompt, never read for commands, Skills or File References. It is parsed once into a type that guarantees non-empty UTF-8 of at most 256 KiB (262,144 bytes). Decoding a Protocol message applies the same check, because the Daemon cannot trust a Client. It belongs to a User Item, so a resumed Session still has it.

### Rules

- **Connection.** If a Daemon is listening, use it. If the socket is missing or refuses the connection, host in process. Any other connection error, including an unsupported version, fails the run.
- **In-process hosting.** It takes no Instance Lock and opens no socket, so nothing else can attach.
- **Shutdown in process.** Disconnect, wait up to 5 seconds for the Session to close and save, then stop MCP servers.
- **Busy check.** Made on the Snapshot, before anything is submitted. A Session whose queued or cut-off turn restarts on opening counts as busy. With no Daemon, the in-process Server refuses a Session with work to continue without opening it, because the run's end would stop that work for good. The error names `miso --resume <uuid>`, so the user can finish that work in the TUI.
- **Takeover.** Until the prompt is taken up, any open Assistant Turn is a takeover, whether an update or a fresh Snapshot shows it. Once the prompt is taken up, alone or together with other people's, everything the root runs belongs to this run, until an Assistant Turn starts only from other people's User Turns, which is a takeover too. So is an open turn when a fresh Snapshot leaves unclear whether their User Turns started it. Subagents already unfinished when the prompt is taken up do not belong to this run. At a takeover, `-p` decides none of that work's calls, sends no Cancel and leaves the work running. Once its submission has been answered, it fails with the `miso --resume <uuid>` line. If the submission was refused, the refusal is the reason given. If the prompt was accepted but not taken up, stderr says that it may still run in that Session and should not be sent again, because the Protocol cannot withdraw it alone.
- **Ctrl-C** always exits 130, whatever follows. It sends nothing before the prompt is submitted or after a takeover is seen. Otherwise it cancels the root's work, as Stop does in the TUI. If the prompt has not been stopped once the Cancel is answered and its updates have arrived, stderr says the same as at a takeover.
- **Denials** carry a note that nobody is available to approve, so the model does not read them as an objection.
- **Lag.** If `-p` falls behind while connected, it attaches again for a fresh Snapshot, as `miso acp` does.
- **Lost Daemon.** The run reconnects for up to 60 seconds, starting a Daemon if none listens, resumes the same Session and follows it to its end. It answers waiting calls and questions again and sends a Cancel that was in flight again. It never sends the prompt again: if the new Snapshot does not show it, the run fails and says that it may still run. A refusal ends the run at once, Ctrl-C ends the wait, and a run whose Server is in its own process has nothing to reconnect to. A Daemon the user stopped (`miso stop`) ends the run with exit code 1 and no reconnect, which would start it again; the run says if its prompt may still run. Amended 2027-01-01 by `docs/specs/2027-01-01-autoupdate/design.md`.
- **Restorations.** `-p` acknowledges Pending Restorations that hold only its own input, by the same rule as `miso acp`.

### Existing modules that grow

| Module | Gains |
|---|---|
| `src/cli.rs`, `src/main.rs` | `-p`, reading stdin, choosing the connection, log role `print` |
| `miso-client` | `follow`, connecting without launching, using a given stream |
| `miso-core` `protocol.rs`, `types/user_turn.rs`, `projection.rs` | The new Action, the User Item field, sending it to the model |
| `miso-agent` `agent_loop/submission.rs`, `agent_loop/command.rs` | Accepting the new Action and refusing built-ins |
| `miso-daemon` `process.rs` | Host setup shared with `hosted` |
| `miso-ui-components` | A one-line note where a prompt had piped text |

`miso-acp` shrinks.

## API Design

### Command line

`miso -p <PROMPT>` (long form `--print`), alone or with `--yolo` and either `--continue` or `--resume <uuid>`. It is rejected with subcommands. A prompt is always required, so piped text alone is an error. Whenever stdin is not a terminal, it is read to its end or until it exceeds 256 KiB, which is an error.

| Exit code | When |
|---|---|
| 0 | Finished with an answer, even if some calls were denied |
| 1 | Bad arguments or input, busy Session, no answer, cancelled by another Client, or any failure |
| 130 | Ctrl-C |

### Protocol

- **New `Action::SubmitPiped { submission_id, text, piped }`**, answered like `SubmitComposer`. `text` keeps the 32,000-character limit and is resolved for Skills and File References. The Agent refuses it if `text` is a built-in.
- Without piped text, `-p` sends `SubmitComposer`, so an older Daemon still works. `-p` refuses built-ins before sending.
- An older Daemon refuses `SubmitPiped` as invalid parameters, and `-p` tells the user to run `/restart`. An extra field on `SubmitComposer` would be ignored instead, and the text silently lost.

### stderr

One line per event:

```
> shell(cargo test)
denied: shell(git push)
miso --resume 123e4567-e89b-12d3-a456-426614174000
```

## Data Model

- **User Item:** one new optional field, `piped`. Existing Session Logs load unchanged, with no migration.
- **Prompt Projection:** piped text is a separate user message after the User Turn's text, labelled `Piped input (data):`. It counts towards context on every later call.
- **Downgrade cost:** an older Miso opens the Session but ignores the piped text. Record this beside `MIN_SUPPORTED` in `crates/daemon/client/src/protocol.rs`.

## Trade-offs

**Rejected**

- **A separate "finished" rule for `-p`:** risks printing a partial answer with exit code 0, and leaves two rules to maintain.
- **A Daemon message when a prompt ends:** redesigns the loop, Daemon and Protocol for something that already works.
- **Always hosting in process:** breaks a running Daemon's ChatGPT login.
- **Starting a Daemon:** leaves a process behind (US-6).
- **Escaping `@`, or a temp file read through `@path`:** changes or truncates the text.

**Known limits**

- The answer appears all at once, because `-p` cannot tell which text is final until the run ends.
- An answer cut off by the token limit still exits 0.
- If other work starts in the Session before the prompt is taken up, the run fails, but the prompt stays there and normally runs later.
- Ctrl-C stops everything the root is running, another Client's work included. If the prompt was queued behind that work, it may still run.
- There is no timeout. A hung model call waits until Ctrl-C.
- Stdin left open with nothing sent makes `-p` wait. `< /dev/null` avoids it.
- With a Daemon running, its environment decides `MISO_MODEL` and API keys. Without one, the current shell's does.
- Without a Daemon, two runs that refresh a ChatGPT login at the same moment can clash, and one may fail. The same applies if a Daemon starts during a run or is still starting when it begins.
- On Linux, `-p` finds a Daemon only if both have the same `XDG_RUNTIME_DIR`. From cron it may miss one and run beside it, with the same clash.
- If a model call fails before it starts, the prompt stays queued in that Session and goes out with its next call.
- A prompt restored to the Composer comes back without its piped text.
- `miso acp` does not show that a prompt had piped text.
- If the run is killed outright, an existing Daemon keeps working on it. Without one, the Session is recovered when next opened.
- A plain `miso --continue` may open a `-p` run, because that is the latest Session.
- `--yolo` is saved with the Session, as in the TUI.

## Delivery

Four PRs, in order:

1. Move the shared rules from `miso-acp` to `miso-client`, with no behaviour change.
2. Add Piped Text: the Action, User Item field, projection and TUI note.
3. Add in-process hosting, and connecting without launching.
4. Add `miso-print` and the `-p` flag, with the docs.

**Documentation:** amend ADR-0015, and say in the root `CONTEXT.md` that a `miso -p` run with no Daemon hosts its own Live Session (PR 3). Update the root `CONTEXT.md` with Piped Text (PR 2). Update `README.md`, `docs/usage.md`, the crate map in `AGENTS.md` and the `miso-development` skill (PR 4).

## Verification

- **`follow`:** the existing ACP tests move with it and keep their meaning. The remaining ACP tests still pass.
- **Piped Text:** a diff with `@@` and `/clear` lines arrives unchanged and loads nothing. Also cover the size limit, a log round trip, an old log, and projection order.
- **`miso-print`:** a scripted Daemon, asserting on stdout, stderr, sent requests and the result. Cover denial on the root and a Subagent, a question, a busy Session, Ctrl-C, failure, lag, a lost Daemon that does and does not come back, and closed stdout.
- **`hosted`:** the real Server with a fake provider, from prompt to answer, including the saved Session and stopped MCP servers.
- **The binary (`tests/`):** arguments, exit codes, Ctrl-C, using a running Daemon, and leaving none behind. A scripted `claude` gives a full answer and handles follow-ups.
- **In PR 4:** confirm that a real `claude` process ends on normal exit and on a second Ctrl-C with a `claude-agent` model.
- `make lint` and `make test` for each PR.

## Open Questions

None block the design.
