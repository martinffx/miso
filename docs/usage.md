# Miso usage

A major release may change configuration keys, keybindings, or the session format;
see the [release notes](https://github.com/martinffx/miso/releases).

- [Using Miso](#using-miso)
  - [Keys and commands](#keys-and-commands)
  - [The Composer](#the-composer)
  - [Sessions](#sessions)
  - [One prompt from the shell](#one-prompt-from-the-shell)
  - [Using Miso from an editor (ACP)](#using-miso-from-an-editor-acp)
  - [Tools](#tools)
  - [How much detail to show](#how-much-detail-to-show)
  - [The fullscreen transcript](#the-fullscreen-transcript)
  - [Approval prompts](#approval-prompts)
  - [Watching children](#watching-children)
  - [Results and cancellation](#results-and-cancellation)
  - [File references](#file-references)
  - [Checklist](#checklist)
  - [Questions](#questions)
- [Configuring Miso](#configuring-miso)
  - [Where Miso reads configuration](#where-miso-reads-configuration)
  - [miso.toml](#misotoml): [environment variables](#environment-variables),
    [tool limits](#tool-limits), [the Config Prompt](#the-config-prompt),
    [warnings and logs](#warnings-and-logs)
  - [Instruction files](#instruction-files) (`AGENTS.md`)
  - [Modes](#modes) (`prompts/`)
  - [Subagents](#subagents) (`agents/`, `.miso/agents/`)
  - [Skills](#skills) (`.agents/skills/`)
  - [Providers and models](#providers-and-models)
  - [Running an external agent](#running-an-external-agent)
  - [Shell permission rules](#shell-permission-rules)
  - [Yolo Mode](#yolo-mode)
  - [MCP servers](#mcp-servers)
  - [Themes](#themes)

# Using Miso

Miso opens a fullscreen transcript: it fills the terminal and scrolls the
conversation itself, so your terminal's scrollback, search and selection work
differently. See [The fullscreen transcript](#the-fullscreen-transcript).

## Keys and commands

### Slash commands

Type `/` in an empty Composer to pick a command. Arrow keys preview each one and
Enter runs it, or inserts a Skill. Esc restores your draft. Typing searches the
names: words match in any order, and letters may have gaps (`/cmt` finds
`/code-commit`). An exact name comes first, then matches at the start of a word,
then inside a word, then with gaps. Descriptions are searched only when no name
matches.

Tab fills in as much of the name as the best matches share, then shows each match
in your draft in turn; Shift+Tab goes back. If only one command matches, Tab
accepts a Skill, and only previews a built-in: Tab never runs or sends anything.
Typing after a preview continues what you had typed.

What you pick [often and recently](#picks) is listed first among matches of the
same kind.

| Command | What it does |
| --- | --- |
| `/help` | Show available commands (`?` in an empty Composer does the same) |
| `/clear` | Start a fresh Session |
| `/quit` | Exit Miso |
| `/exit` | Exit Miso and stop the daemon. Other open terminals start it again; `miso stop` keeps it stopped. Unfinished work [continues](#after-a-restart-or-crash) when the daemon next starts |
| `/restart` | Restart the daemon on the installed build; the terminal [moves to it](#after-an-update), keeping your drafts |
| `/model` | Choose the active model, from any provider |
| `/theme` | Choose the theme for this run |
| `/mode` | Choose the prompt Mode |
| `/plan` | [Start planning](#review-a-plan): `/plan` switches to Plan Mode, `/plan <task>` also sends the task |
| `/config` | Open the Config Prompt: view and save settings |
| `/mcp` | Open the Config Prompt on its [MCP tab](#the-mcp-tab): the servers and their status. Works while servers connect and during a turn |
| `/trust` | Trust or distrust this folder. For the shell Sandbox it applies from the next Session; the folder's approved `.mcp.json` servers start or stop between turns |
| `/reload` | Re-read `miso.toml`, Modes, instruction files, skills and agent definitions. Open Sessions keep their [MCP servers](#when-changes-apply) running |
| `/update` | [Check for a new release](#updates) now, and ask whether to install it |
| `/agents` | View child agents |
| `/usage` | Show token counts, cache share and cost by model for this Session and its Subagents |
| `/context` | Inspect the latest reported context window of main or a Subagent |
| `/permissions` | View and edit shell permission rules and [MCP rules](#mcp-servers) |
| `/auto` | Toggle automated approval review for this Session |
| `/yolo` | Toggle [Yolo Mode](#yolo-mode) for this Session |

Built-ins take no arguments, except `/plan <task>` (`/clear x` is an error and keeps your text). Unknown
`/something` text is sent to the assistant as an ordinary message. Skills also
appear in the picker; see [Skills](#skills). A space after `/plan` or the name of a Skill closes the
picker and keeps the text, so Enter sends what you typed, arguments included.
After any other command, a space is part of the search.

### Composer keys

| Keys | Action |
| --- | --- |
| Enter | Submit |
| Shift/Ctrl/Alt+Enter | New line |
| Shift+Tab | Next Mode |
| Ctrl+A / Ctrl+E | Start / end of line |
| Ctrl+B / Ctrl+F, Alt+B / Alt+F | Back / forward by character, by word |
| Ctrl+P / Ctrl+N | Up / down a line (history at the first / last line) |
| Ctrl+K / Ctrl+U | Delete to end / start of line |
| Ctrl+W, Alt+Backspace | Delete previous word |
| Alt+D | Delete next word |
| Ctrl+D, Delete | Delete the character under the cursor |
| Ctrl+T | Show or hide the full [checklist](#checklist) |
| Ctrl+O | [Toggle detail](#how-much-detail-to-show) and press again to return to the starting level |
| `@` | Open the [file picker](#file-references) |
| Tab / Shift+Tab, in the [command](#slash-commands) or [file](#file-references) picker | Complete, then next / previous match |
| Ctrl+Space | [Select text with the keyboard](#the-fullscreen-transcript) in the fullscreen transcript |
| F3 | [Find text](#the-fullscreen-transcript) in the fullscreen transcript |

### Ctrl+C and Esc

While you [select with the keyboard or find](#the-fullscreen-transcript), Esc only
leaves that; Ctrl+C acts as below. With a [mouse selection](#the-fullscreen-transcript),
and no prompt or Modal open, Esc clears it and does nothing else. With that
transcript scrolled up, and no
prompt, picker, permissions panel or unfinished key sequence open, Esc returns to the
latest output and does nothing else. Ctrl+C is not affected. Otherwise:

1. In a [plan review](#review-a-plan), either one dismisses it. While an
   approval or question [prompt](#approval-prompts) is on screen,
   either one acts on it. Only main's approval can reach the exit, and only while
   a cancel it sent has not landed: Ctrl+C cancels the turn once, the next Ctrl+C
   asks to exit without clearing your draft, and a further Ctrl+C within 1.5
   seconds quits. Esc cancels again and resets that sequence, so Esc then Ctrl+C
   cancels instead of asking to exit. A Subagent's approval and a question never
   ask to exit.
2. While you are writing a `!` shell command (below), either one closes it first
   and keeps the text as an ordinary draft; the next press acts as below. Not
   while its submission waits for an answer: that is work like any other.
3. In a Subagent's view, Esc returns to main and leaves that Subagent's draft;
   Ctrl+C clears that draft in one press and stops the Subagent in the next.
   Neither touches main's work, and Ctrl+C never asks to exit there.
4. Otherwise on main, while the assistant is working, Esc cancels the work and
   leaves the draft, while Ctrl+C clears a non-empty draft in one press and
   cancels the work in the next. Only the text a submission still holds is not a
   draft to clear. Cancelling the turn shows `interrupted`. If the model has not
   started replying, no turn starts: the messages you sent, and any queued
   behind them, return to the Composer above your draft, and nothing is sent
   with your next message. A `!` shell command you ran stays in the history. If
   the call was delivering a Subagent's result, the result is kept and goes
   with your next message; nothing is sent before that.
5. Otherwise, if the Composer has a draft, either one clears it.
6. Otherwise Ctrl+C asks you to press it again within 1.5 seconds to exit. Esc
   does nothing.

On main, with no prompt on screen, once Ctrl+C has sent a cancel that has not
landed, another Ctrl+C clears a draft as usual and with nothing to clear it
asks to exit rather than cancel again, so work that never settles cannot keep
Miso open. Esc cancels again.

### Keybindings

Every key above can be changed in the `[keybinds]` table of
[`miso.toml`](#misotoml). Values are strings.

```toml
[keybinds]
leader = "ctrl+x"
command.model = "<leader>m,ctrl+o"   # comma: alternatives
command.theme = "<leader>t y"        # space: a sequence, at most leader + 3 keys
composer.cycle_mode = "none"         # "none" or "" unbinds
```

Action IDs are dotted, so `command.model = "..."`, `"command.model" = "..."` and
a `[keybinds.command]` section with `model = "..."` all mean the same entry.
Setting one action twice, in two of these forms, is an error.

- A key is `(ctrl|alt|shift)+…key`, for example `ctrl+o` or `shift+enter`. Keys
  are `a`-`z`, `0`-`9`, any single punctuation character, `comma`, `space`,
  `enter`, `esc`, `tab`, `backspace`, `delete`, `up`, `down`, `left`, `right`,
  `home`, `end`, `pageup`, `pagedown` and `f1`-`f12`.
- An entry replaces that action's defaults entirely. If its sequence equals,
  begins or extends a default's, that default is dropped silently and your entry
  wins; the other action keeps its remaining defaults. Two of your own entries
  that clash are an error.
- Shift cannot modify a character: write `?` or `ctrl+b`, not `shift+m` or
  `ctrl+shift+b`. `shift+tab`, `shift+enter`, `shift+home` and the like are fine.
- The leader key alone cannot be bound while a leader is set.
- A modified arrow, `home`, `end`, `delete`, `tab` or `esc` with no binding of its own acts as the bare key (`ctrl+left` moves left unless `ctrl+left` is bound). `enter` never falls back. A modified arrow that falls back moves the cursor but does not recall history; only a key bound to `editor.cursor.up` or `editor.cursor.down` itself does.
- `<leader>` stands for the leader key (default `ctrl+x`). `leader = "none"`
  turns the leader off, which drops the default leader bindings. `leader = "ctrl+space"` takes that key from
  `transcript.select`, and `leader = "f3"` takes its key from `transcript.find`;
  that action then has no key until you bind one.
- After a partial sequence, such as the leader, a which-key popup lists what can
  come next. Sequences and the popup apply only in the Composer. Esc cancels a
  partial sequence, so `esc` cannot follow the first key of a sequence (a config
  error); a lone `esc` binding is fine.
- `composer.newline`, `composer.interrupt`, `composer.cancel` and every `editor.*` action take single
  keys, not sequences.
- Keys inside the file picker, command picker, prompts, [plan review](#review-a-plan), permissions panel and
  Usage and Context Panel are fixed. The panel also accepts `editor.cursor.up`
  and `editor.cursor.down`. Fixed keys also include PageUp, PageDown, the Esc that returns to the latest
  output, the keys inside keyboard selection, and find's Ctrl+N, Ctrl+P, Enter and
  Esc in the [fullscreen transcript](#the-fullscreen-transcript). Find's query is
  edited with your `editor.*` keys.
- An invalid entry (an unknown action or key, a sequence that is too long, one
  sequence bound to two actions or being the start of another) stops Miso at
  startup with an error naming the entry. `command.provider` is no longer an action
  (`/model` lists every provider), so remove any binding for it.

| Action | Default |
| --- | --- |
| `command.help`, `clear`, `quit`, `model`, `theme` | `<leader>h`, `n`, `q`, `m`, `t` |
| `command.mode`, `agents`, `permissions`, `auto`, `yolo` | `<leader>o`, `a`, `s`, `u`, `y` |
| `command.usage`, `context` | `<leader>b`, `w` |
| `command.plan` | `<leader>p` |
| `command.config`, `mcp`, `trust`, `reload`, `update`, `restart`, `exit` | `<leader>c`, `i`, `d`, `e`, `g`, `r`, `x` |
| `composer.submit` | `enter` |
| `composer.newline` | `shift+enter,alt+enter` |
| `composer.send_queued` | `ctrl+enter` |
| `composer.interrupt` | `esc` |
| `composer.cancel` | `ctrl+c` |
| `composer.cycle_mode` | `shift+tab` |
| `checklist.toggle` | `ctrl+t` |
| `verbose.toggle` | `ctrl+o` |
| `transcript.select` | `ctrl+space` |
| `transcript.find` | `f3` |
| `picker.commands`, `picker.help`, `picker.files` | `/`, `?`, `@` |
| `editor.cursor.left`, `right`, `up`, `down` | `left,ctrl+b`, `right,ctrl+f`, `up,ctrl+p`, `down,ctrl+n` |
| `editor.line.start`, `editor.line.end` | `home,ctrl+a`, `end,ctrl+e` |
| `editor.word.back`, `editor.word.forward` | `alt+b`, `alt+f` |
| `editor.delete.forward` | `delete,ctrl+d` |
| `editor.delete.word_back`, `editor.delete.word_forward` | `ctrl+w,alt+backspace`, `alt+d` |
| `editor.delete.to_end`, `editor.delete.to_start` | `ctrl+k`, `ctrl+u` |
| `editor.tab` | `tab` |

Terminals without the Kitty keyboard protocol cannot report `shift+enter` or
`ctrl+enter`, so those bindings never fire there; rebind
`composer.send_queued` to send queued messages from one. Binding
`composer.newline` to `ctrl+enter` leaves `composer.send_queued` without a key.
A binding on a printable key wins over typing it. Miso ignores a key pressed with Super (Cmd),
Hyper or Meta, arrows included.

## The Composer

**Steering.** You can type while the assistant is busy. Your message is queued
and reaches the model at the next safe point: when the reply finishes, on cancel
of a reply that has started, or when a tool settles. It can cut the current reply short there. Each message
starts with its own `>`, and a line under the last queued one says how it
waits. Ctrl+Enter sends queued messages now: it stops the current reply and any
running tool, keeps your unsent draft, and does nothing when no message is
queued or one is still loading its files. It works in main only, because
stopping a Subagent ends its Assignment. If preparing a message
fails (for example a bad `@path`), the text returns to the Composer above any
newer draft.

**Highlighting.** The Composer draws what it recognises in the accent colour: a
built-in command or Skill that starts the message, `@agent` names and `@path`
[file references](#file-references). It does not check that a file exists. A
shell command (below) has no highlighting. While a Skill with an
`argument-hint` has no arguments, the hint is shown in muted text after the
command; it is not part of your message.

**Shell commands.** Type `!` first in an empty Composer to run a command yourself, such
as `!git status`. It runs as in your own shell: outside the [sandbox](#the-shell-sandbox),
with Miso's full environment and your permissions, with no prompt, in any Mode and any
folder. A finished command is one line, `> shell(git status)`; a failed one (non-zero
exit, timeout or error) also shows the last three lines of its output. The model is sent
the command and its output, and answers it unless you cancelled it. While you write one
the Mode Line reads `! shell command (esc to exit)`: the first Esc or Ctrl+C closes it,
keeping the text as an ordinary draft (see [Ctrl+C and Esc](#ctrlc-and-esc)).

**History.** Up on the first line recalls older submissions and Down on the last
line moves back toward newer ones; going past the newest restores your draft.
History keeps the last 100 accepted submissions, skips consecutive repeats, lasts
for the whole run (it survives `/clear`), and is lost on exit.

**Limits.** Prompts and question notes share a 32,000-character limit. An edit or
paste that would exceed it is rejected whole, leaving your draft and cursor alone.

**Status bar.** Under the Composer: `model  ⎇ branch  (+N,-M)`. The model is the last part
of its Model ID (`openrouter/amazon/ergo-1.0` shows as `ergo-1.0`). The counts are
tracked changes against `HEAD` (untracked files are not counted). The branch and
counts hide on a detached `HEAD`, outside a repository, or in a folder you have not
trusted while the sandbox is active. Git state refreshes at startup, on `/clear` and
when a turn ends, within `file_reference_git_timeout_ms`.

Against the right edge of the Status Bar sit the Session's context fill, token usage and
cost: `72.4k (18%) · ↑12.3k ↓4.1k · ⟳8.0k (65.0%) · $0.42`. That is how many tokens the last
prompt used and how full that is against the model's input limit (or its context window
when no input limit is known), coloured green, yellow from 50% and red from 80%.
Next come input and output tokens, cached tokens and the cost. The percentage beside `⟳` is the share
of all input tokens served from cache. It appears once there are input tokens.
As the terminal narrows, Miso hides the cache percentage first, then input and
output tokens, diff counts, cached tokens, cost and branch. Last the
model name is cut; the context fill stays. Subagent usage counts
toward the parent Session. OpenRouter reports its own cost. Other costs are
estimated from [models.dev](https://models.dev) prices, which Miso caches at
`$XDG_CACHE_HOME/miso/models-dev.json` (or `~/.cache/miso/models-dev.json`) and
refreshes at startup when the cache is more than a day old. A `+` after the cost
means some calls could not be priced. The segment is hidden until the first call reports usage.

`/usage` opens the Session totals and costs by model, including running and
completed Subagents. `/context` shows the latest reported model call on main.
Press Enter on main to choose a Subagent. The estimates marked `~` show how
the prompt divides up. After a daemon restart the next call supplies the details.

Tab or click a tab to switch. Use ↑ and ↓ or the wheel to scroll. Press Enter
or click a group to expand or fold it. Esc returns to your conversation and draft.

The bottom row shows the active Mode (`</> code mode (shift+tab to cycle)`), with
its own icon and colour (`</>` code, `≡` plan, `◆` a custom Mode),
a `yolo` badge while [Yolo Mode](#yolo-mode) is on and an `auto` badge while Auto Approval
is on.

## Sessions

Miso stores each Session as an append-only log of JSON lines under
`$XDG_CONFIG_HOME/miso/sessions/{project-key}/{session-id}.jsonl` (or
`~/.config/miso/sessions/…`); a subagent's log sits under
`{session-id}/children/{child-id}.jsonl`. Each settled change is appended; nothing
is rewritten. Text still streaming when Miso is killed is lost.

If a change cannot be saved, anything after the failure is lost, and until you
close the Session in every Miso and open it again, only `read`, `skill` and `!`
commands still run.

Only one Miso process can have a Session open. A second one that resumes it fails
with "Session <id> is open in another Miso process"; the Session frees up when the
first exits or crashes.

- `miso` starts a new Session.
- `miso --continue` (`-c`) reopens the most recently updated Session whose Workspace Root is the current one.
- `miso --resume` (`-r`) without an id lists the Sessions started from this directory, most recent first. Enter resumes the highlighted one and Esc leaves. It needs a terminal, and `-p` needs an id.
- `miso --resume <session-id>` (`-r`) reopens one exact full UUID of this project, from any of its worktrees; the Session runs in its own stored Workspace Root. A Session is tied to its Workspace Root; if that directory was removed, recreating it (for example with `git worktree add`) lets the Session resume.
- `miso sessions` prints the same list with full UUIDs, for `--resume <session-id>`. `--all` lists every Project's Sessions, with the directory each was started from.

Neither list starts the daemon, so looking does not continue cut-off work.

Quitting prints the command that reopens the Session. From
[the fullscreen transcript](#the-fullscreen-transcript), which by itself leaves nothing
in the terminal, it prints the startup banner's header (the cat, version, provider, model,
working directory, theme and sandbox state, as they are when you quit), the command and the
Session's usage by model:

```text
 ▄▄       ▄▄                          │  version: 1.0.0
 █ ▀▄▄▄▄▄▀ █    ▄   ▄ ▄▄▄  ▄▄▄  ▄▄    │  provider: opencode-go
▄▀         ▀▄   █▀▄▀█  █  █    █  █   │  model: deepseek-v4.1-flash
█ ▄▄▄   ▄▄▄ █   █   █  █   ▀▀▄ █  █   │  cwd: /Users/me/code/miso
▀▄    ▀    ▄▀   █   █ ▄█▄ ▄▄▄▀ ▀▄▄▀   │  theme: catppuccin
  ▀▄▄   ▄▄▀                           │
     ▀▀▀                              │
sandbox: seatbelt (on)

Resume    miso --resume 123e4567-e89b-12d3-a456-426614174000

Usage
  opencode-go/deepseek-v4.1-flash  ↑53.1k ↓797 · ⟳34.5k · <$0.01
  openai/gpt-5                     ↑12.0k ↓1.2k · ⟳8.0k · $0.03
  total                            ↑65.1k ↓1.9k · ⟳42.5k · $0.04
```

In a terminal it is coloured in your theme; output that is not a terminal gets plain text.

There is a row for each model the Session used, in order of first use, Subagents
included. Each row shows input and output tokens, the cached token count,
then the cost. A `+` marks a cost that is missing some calls, and an unknown cost is
left out. `unattributed` is usage recorded without a model, as by an older Miso.
`total` shows when there are two or more rows to add up. With no usage there is no
`Usage` block.

A Session with no turns cannot be reopened, so quitting it prints nothing. A
forced exit (a second SIGHUP or SIGTERM) prints nothing either.

With `flush_on_exit = true` in [`miso.toml`](#misotoml), quitting first prints the
fullscreen transcript: the startup banner and the whole conversation with
Miso's own agent, even while you view a Subagent. It uses the current width and
[detail level](#how-much-detail-to-show), including any groups and calls you left
open in the main transcript. The summary follows. Text still streaming prints as
it stands. Output that is not a terminal gets plain text. Earlier turns of a long
Session are read from the Daemon as they print. If it cannot be reached, the turns
Miso holds print, with a line saying that earlier history is missing.

An [ACP Session](#running-an-external-agent) can continue only in the recorded
CLI conversation. The following provider fallback applies to native Sessions.

Every native root Session records its Model ID, and resuming
restores it, so the next message goes to that provider. Other settings come from
your current config; a Session saved before this change has no Model ID and uses your config. A Session whose profile was removed from the config resumes on the default model.
If that provider has no credential (you logged out, or the variable is unset), or its login has
expired and cannot be renewed, the Session still opens and shows the error with the fix. The same
goes for a new Session. A message sent meanwhile fails and stays queued; it goes out with the next call, after you log in
or switch provider with `/model`.
Child (subagent) Sessions are excluded from `--continue` and
`--resume`.

**Older session files.** The first time Miso opens a v4 or v5 `{session-id}.json` file it
imports it into a `.jsonl` log and removes the old file, so older Miso builds can no
longer open that Session. It does not migrate anything older than v4:
`--continue` skips such files with a logged warning and resumes the newest readable one;
`--resume` on one fails with "written by an older miso, not migrated". Those are
not rewritten or deleted.

### The daemon

Miso's work runs in a background daemon. `miso` and editors start it when they need
it, and it keeps running after you close every terminal, until something stops it.

| Command | What it does |
| --- | --- |
| `miso start` | Start the daemon without opening a terminal UI |
| `miso stop` | Stop it, and say how many Sessions had unfinished work |
| `miso restart` | Replace it with one from this Miso, for example after an update |
| `miso status` | Show whether it runs, its version, its socket and its log. Exits 1 when it is not running |
| `miso update` | Install the latest release; see [Updates](#updates) |

After `miso stop`, open terminals show `daemon stopped` and keep your draft. Sending a
message starts the daemon again. An editor thread does the same with its next prompt.
Both keep the Mode, and the model of a Session with no turns. If the Session now has
another Mode or model all the same, for example because another terminal changed it, the
message is not sent: a terminal keeps your draft and an editor shows an error. Send it
again to use the new one. A `miso -p` run that was using the daemon ends with exit code 1,
and its prompt may still run when the daemon next starts.
An editor with no thread open does not hear of the stop, so listing its Sessions can
start the daemon.

`miso stop`, `miso status` and `miso update` work with a broken `miso.toml`. The daemon
does not start by itself when you log in.

### Updates

A Miso installed with the installer script can update itself. A build from source
never checks or updates; update it the way you built it. Version 0.1.0 cannot
update itself, so run [the installer](../README.md#install) once more.

Set `update` in `miso.toml`, or in [`/config`](#the-config-prompt):

| `update` | What happens |
| --- | --- |
| `"ask"` (default) | Miso asks before it downloads anything |
| `"auto"` | Miso installs a new release without asking, and one already on offer as soon as you choose this |
| `"off"` | Miso checks only when you run `miso update` or `/update` |

The daemon checks when it starts, if the last check is more than a day old, and
then daily. With `ask`, a terminal that starts when a new release is already known
offers **Update**, **Always update automatically** and **Skip this version**; Esc
asks again at the next launch. A release found later only shows a notice.
`/update` checks now and offers any newer release, a skipped one too.

An install downloads the release, verifies its checksum, runs it once and then
replaces the binary. If any step fails, the old binary stays. If Miso cannot write
to its folder, it says so; it never asks for `sudo`.

Once a release is installed, the daemon restarts on it as soon as no command is
running in any Session: no tool call or `!` command, no prompt still being
accepted, and no turn of an [external agent](#running-an-external-agent). A reply
being written, an approval, a question or a plan review does not delay it. Work
then carries on [as after any restart](#after-a-restart-or-crash), and open
terminals [move to the new build](#after-an-update), keeping your drafts.
`/restart` switches at once. A release you installed by hand is moved onto too,
once a check finds it.

`miso update` checks and installs whatever `update` says:

| Result | What it prints | Exit code |
| --- | --- | --- |
| Updated | `Updated miso 0.2.0 to 0.3.0`, and, if a daemon runs, `The daemon switches when no command is running` | 0 |
| Updated, but the daemon cannot be told, for example because it is too old | `Updated miso 0.2.0 to 0.3.0`, then `Run miso restart to switch` | 0 |
| Nothing newer | `miso 0.3.0 is the latest version` | 0 |
| Source build | `This miso was built from source; update it the way you built it` | 1 |
| Offline, bad checksum or unwritable folder | The reason | 1 |

A check is one request to `https://github.com/martinffx/miso/releases/latest`.
Miso reads the version from where it redirects and does not follow it. An install
makes two more requests, for the release archive and its checksum, which GitHub
redirects to its file host. They carry no identifiers, and the User-Agent is
`miso`. To stop the daily check, set `update = "off"`.

### After a restart or crash

For an [external agent](#running-an-external-agent), check the transcript before
retrying interrupted work. The restart rules below describe native Sessions.

`miso stop`, `miso restart`, `/restart`, `/exit`, `miso auth`, a signal to the daemon and a crash all stop it
in the middle of whatever it is doing. The next daemon carries that work on, for
main and Subagents, even with no terminal attached, so **it can spend tokens and
change files while nobody is watching**.

- A reply that was being written is asked for again. The part already written may
  be lost.
- Finished tool results are kept. A `read` or `skill` call that was running runs
  again. Other calls that were running, and `!` commands, do not run again. The
  model is told that a call may have partly run.
- A call that had not started goes through approval again. One from a reply that
  was still arriving is cancelled.
- Queued messages are sent. A message to main that was still loading its files
  returns to the Composer.

Miso does not continue:

- work you cancelled;
- a turn waiting for your approval, answer or plan review. It asks again when you
  open the Session;
- work cut off five times before its answer finished. Finished tool calls do not
  count;
- a Session started outside Git whose directory is now in a Git repository.
  `--continue` and `--resume` do not find it either;
- work that Miso 0.1.0 was doing, or work in a Mode that no longer exists. It ends with an
  error when the Session opens, and you can send a new message.

To stop work for good, cancel it before you stop Miso.

Nothing runs until something starts the daemon again: an open terminal or editor
thread does when it reconnects, otherwise the next `miso` you start. A [`miso -p` run](#one-prompt-from-the-shell)
that was using the daemon also starts it; a new `miso -p` does not. After `miso stop`,
open terminals and editor threads wait for what you send next, and a `miso -p` run does
not start it. A shell command that was running when Miso crashed may still be running
when the work continues.

A Session that continues before any terminal opens it uses the environment of your
login shell (`$SHELL`), run in the directory the Session was started from. Variables
set by hand in a terminal, or by your desktop (such as `SSH_AUTH_SOCK`), are missing
unless a startup file sets them. Bash does not load direnv there. The Session keeps
this environment until it closes, even if you open it meanwhile. If the shell fails
or takes more than 5 seconds, the Session waits for you to open it and uses your
terminal's environment.

The line above the Composer reads `Continued after a restart` until the answer
finishes. After five cut-offs it reads
`Stopped after 5 restarts without progress.`

### After an update

If you install a newer Miso yourself, the daemon started by the older one keeps
running until it restarts, or until a [check](#updates) finds the new binary. If it
is too old for the new one, `miso` asks before it restarts it. Restarting stops the work the daemon is
doing and keeps finished turns. Work that Miso 0.1.0 was doing does not continue.

To let that work finish first, answer no, then close every older `miso` and any
editor using it. A daemon older than 0.2.0 exits five minutes after its work ends,
and each new `miso` you try starts the five minutes again.

`miso -p` and `miso acp` do not ask. They fail and tell you to run `miso` in a
terminal.

An open terminal moves to the new build by itself when it reconnects to a daemon
of another build, as after `/restart` or `miso restart`, or when the daemon no longer
accepts this terminal's version. After `miso stop` it moves once your next message has
started the daemon and been answered. It
keeps your unsent drafts (a Subagent's too), each cursor, the Composer history,
the Session and the Mode, and a Session with no turns keeps its model. Open panels
close and the transcript returns to the bottom. It then reads
`Updated to miso X.Y.Z` if the version rose, else `Restarted on miso X.Y.Z`,
unless the daemon is of yet another version, which the line about that says
instead. Flags such as `--yolo` are not carried over. If a
prompt's answer was lost when the connection dropped, its text is still in the
Composer and the notice says it may already have been sent.

The move waits while a question, an approval or a plan review is on screen, and
while a prompt you sent has not been answered, unless the daemon no longer accepts
this build. If the new binary cannot run or is too old to take the drafts over,
they cannot be saved or it cannot be started, the terminal stays as it is and
says why. A terminal the daemon refused shows the refusal instead, and quits if
nothing is unsent.

If the new `miso` starts and then fails, for example on a bad `miso.toml`, your
drafts are kept and it prints the command that brings them back:

```bash
/path/to/miso --relaunched <file>
```

If the Session is no longer there, your drafts open in a new one. A file Miso
cannot read is left as it is, and it says where.

## One prompt from the shell

Use `miso -p "prompt"` (or `--print`) to ask one question without opening the TUI.

```sh
miso -p "How do I run the tests?"
git diff | miso -p "Review this diff for regressions" > review.md
miso --continue -p "Which change should I test first?" < /dev/null
```

Give a nonblank prompt of up to 32,000 characters, even when piping text in.
The prompt can use [file references](#file-references) and [Skills](#skills).
Miso refuses built-in commands such as `/clear`. You can combine `-p` with
`--yolo` and either `--continue` or `--resume <uuid>`. Subcommands, `--quiet`
and `--verbose` conflict with `-p`.

### Input and output

When stdin is a pipe or file, Miso reads it to the end and sends it after the
prompt as literal text. Lines such as `@@` and `/clear` in a diff pass through
unchanged. Empty stdin adds nothing. Miso rejects invalid UTF-8 and stops
reading as soon as the input exceeds 256 KiB (262,144 bytes). If a script
keeps stdin open, use `< /dev/null` to skip the wait.

Miso waits for the run and its Subagents to finish, then writes the final
answer to stdout all at once. This is the text after the last tool call in the
final Assistant Turn. Tool calls, intermediate text, denials such as
`denied: shell(git push)` and errors go to stderr. On success the last line of
stderr gives the command to reopen the Session in the TUI.

When a provider refuses a call with a rate limit or because it is overloaded,
Miso [waits and sends the call again](#rate-limits-and-overload). Each wait is
one line on stderr, such as `rate limited · retrying in 12s`.

| Exit code | Meaning |
| --- | --- |
| `0` | Miso printed an answer. It may be cut short by the model's token limit. |
| `1` | Invalid arguments or input, a busy Session, no answer, cancellation by another Client or another failure. |
| `130` | You pressed Ctrl-C. A second Ctrl-C exits immediately. |

If the daemon stops during a run, as on `/restart`, `miso -p` reconnects for up
to 60 seconds, starting the daemon if needed, and carries on in the same Session.
It never sends the prompt again. If the reopened Session does not show the
prompt, or the daemon does not come back or no longer supports this `miso`, the
run exits 1 and says the prompt may still run. Ctrl-C ends the wait. With no
daemon running, `miso -p` runs on its own and has nothing to reconnect to.
After `miso stop` it does not reconnect: it exits 1.

### Running unattended

Miso declines questions and denies calls that would wait for your approval,
including Subagents' calls. It tells the model that nobody can approve them
so it can carry on. Permission Rules and Auto Approval still apply. A folder
you haven't trusted stays untrusted, and Miso skips any `.mcp.json` awaiting
approval. It saves neither decision.

If a plan is waiting for review in an attached TUI, `-p` exits with code 1,
prints the resume command on stderr and leaves the review open.

**Use `--yolo` with care.** [Yolo Mode](#yolo-mode) takes effect across the
whole Session as soon as Miso enables it. It applies to concurrent work and
stays on when you resume, even if you interrupt the run after enabling it.

### Following up and stopping

Each run starts a new saved [Session](#sessions) by default. A plain
`miso --continue` can therefore open your latest shell run. Use
`miso --resume <uuid> -p "follow-up"` to pick a specific Session.
Miso saves piped text with the prompt and counts it towards context on later
calls. A prompt restored to the Composer loses its piped text, and `miso acp`
shows no indication that a prompt had piped text.

If the Session is working or waiting for you, Miso refuses the new prompt.
With no daemon, a Session with work to continue, such as a cut-off turn or a
queued prompt, is refused without being opened, so finish that work first.
If a model call fails before it starts, the prompt stays queued for the next
call. `miso --continue -p` refuses another prompt until you finish or clear
the queued one in the TUI. Open the Session with `miso --resume <uuid>` to
check before retrying.

There is no timeout. Ctrl-C stops the Session's current work, including
Subagents and work another Client started. If other work starts ahead of your
prompt, `-p` can fail and leave that work running. A queued prompt may still
run, even after Ctrl-C. If stderr warns that it may still run, resume the
Session before sending it again.

### Running with or without a daemon

`-p` uses a running daemon and its environment for `MISO_MODEL` and API keys.

Killing `-p` outright leaves the daemon working. With no daemon, Miso uses the
current shell's environment and runs the Session in the same process. It leaves
no daemon behind. If you kill that process, no daemon picks its work up: it
[continues](#after-a-restart-or-crash) when you next open the Session.

If two processes refresh the same ChatGPT login at once, one may fail.
This can happen when two runs start without a daemon or a daemon starts during
a run. On Linux, check that `XDG_RUNTIME_DIR` matches the daemon's, especially
from cron. With a different value, Miso may miss the running daemon and refresh
the login separately.

## Using Miso from an editor (ACP)

To drive a coding CLI from Miso, see [Running an external agent](#running-an-external-agent).

`miso acp` lets an editor that speaks the Agent Client Protocol (ACP v1) drive Miso.
The editor starts it and talks to it over stdio; it is another Client of the daemon, so
editor threads and terminal Sessions are the same Sessions.

Install with `make install` (puts `miso` in `~/.cargo/bin`). In Zed, add a custom agent
to `settings.json`:

```json
{
  "agent_servers": {
    "Miso": {
      "type": "custom",
      "command": "/path/to/miso",
      "args": ["acp"]
    }
  }
}
```

Sign in first with `miso auth`; without a login the thread opens and shows how to sign in. If the
daemon cannot start, the error names the log path. Logs go to `miso.log`, never to stdout.

What works in the editor:

- Prompts with streamed text, reasoning, tool calls, the checklist and usage. `edit` and
  `write` show as diffs.
- Following the agent: the editor can open each file `read`, `edit` and `write` work on. A
  read opens at the line it starts from; an edit or write names only the file.
- Shell approvals: Allow once, Always allow (when the call offers rules) and Deny. If
  another Client decides first, the editor's request is withdrawn.
- Stop (`session/cancel`) cancels the turn.
- Listing, loading and resuming Sessions, including those made in the terminal. A turn
  started in the terminal streams into the open thread. Zed's thread import lists
  without a directory, so a Session saved by a v4 build appears only after it has been
  opened once from its directory.
- Thread titles are the first prompt. A Session started with Approve and clear context is
  titled with the plan's first heading, else its file name.
- Model (every signed-in provider), Mode, Yolo Mode and Auto Approval as config options;
  the last two are on/off toggles. A change made in the terminal updates the editor. A
  model or mode picked in the editor applies to that Session only.
- The question tool as a form; dismissing it declines the question.
- Each Subagent as a child thread, with its approvals there. An editor without child
  threads sees the Subagent as a tool call on the parent, and its approvals on the parent.
- Folder trust: the first thread in a folder with no saved decision, when a sandbox is
  active, shows a Trust / Don't trust form. The answer is saved. Dismissing it saves
  nothing and the folder acts as untrusted. Your home directory and its parents are never
  asked about. An editor without forms continues untrusted.
- Closing a thread or the editor never stops work; only Stop does. When the editor exits,
  the daemon finishes the turn.
- Unless `miso stop` stopped it, if the daemon is lost, `miso acp` reconnects for up to 60 seconds, starting the daemon if
  needed, and the thread carries on in the same Session and Mode. What you send meanwhile
  waits, and Stop drops a waiting prompt. A waiting prompt is sent only in the Mode and
  model you saw or picked. If one of them cannot be set back or changed, or was changed
  elsewhere meanwhile, the prompt is not sent and fails saying so; check the thread and
  send it again. A running prompt stays open and ends when the
  continued turn settles. If the restarted daemon will not continue the work, the prompt
  ends: as cancelled if you had stopped it, else with the reason. A thread with no prompt yet
  also keeps its model. Its Yolo Mode and Auto Approval are off; turn them on again.

Known limits:

- ACP v1 has no busy state, so a turn started in the terminal streams in but the editor
  may show the thread as idle.
- A prompt stays open until the whole Session settles, so turns queued from a terminal
  meanwhile hold it open.
- A `write` over an existing file shows as a new file.
- MCP servers from the editor are ignored (warning logged). Images, embedded resources,
  the editor's file and terminal methods, delete, close and fork are not supported.
- `/clear`, `/quit`, `/model`, `/config`, `/plan` and the other terminal-only commands are
  refused with a message. `!command` is sent as ordinary text.
- Without `close`, each opened thread keeps its daemon connection until the editor exits.
- An editor without forms leaves a question from another Client's turn for a Client that
  shows it; until then a prompt sent meanwhile waits behind it, and Stop clears it.
- Rare gaps during a reconnect can end a prompt early or show it as another Client's.

## Tools

These are Miso's native tools. An [external CLI](#running-an-external-agent)
controls its own tools and sandbox.

| Tool | Purpose | Modes |
| --- | --- | --- |
| `read` | Read bounded UTF-8 text from a file | All |
| `write` | Create or atomically replace a text file | Code and custom |
| `edit` | Replace one exact match, or all when requested | Code and custom |
| `shell` | Run a command after approval | All |
| `skill` | Load a skill's instructions | All |
| `todo` | Replace or clear the Session checklist | All |
| `question` | Ask you structured questions | All |
| `plan` | [Draft a plan and request review](#review-a-plan) (root only) | Code for entry, Plan for drafts and review |
| `subagent` | Start, message and stop child agents (root only) | All |
| `mcp__<server>__<tool>` | A tool of an [MCP server](#mcp-servers) you configured | Code and custom; Plan only for tools the server marks read-only |

MCP tools exist only when you configure [MCP servers](#mcp-servers). Every MCP call needs approval
unless an MCP rule or [Yolo Mode](#yolo-mode) allows it, in every Sandbox mode.

File tools use the **Workspace Root**: the Git worktree root, or the launch
directory outside Git. Paths that escape it, including through symlinks, are
rejected. File mutations run without approval. Miso does not list directories or
handle binary files, images, PDFs, fuzzy edits, undo, or file watching.

Ready tool calls can run while others wait for approval, so calls do not always
execute in the provider's order. Mutations to the same file never run at the same
time. Your `@path` reads have priority for free capacity.

If Miso stops after a write commits but before its result is saved, the Session
shows that call as interrupted even though the file changed.

### The `shell` tool

This covers the model's calls; a [`!` command](#the-composer) you type is yours and is
neither approved nor sandboxed.

Every shell call shows the full command, timeout, Workspace Root, and resolved
interpreter for approval unless a [permission rule](#shell-permission-rules)
matches, `/auto` approves it or [Yolo Mode](#yolo-mode) is on. Allowed commands run from the
Workspace Root, by default (`[sandbox] mode = "on"`) in an OS [sandbox](#the-shell-sandbox).
With `mode = "off"`, or when no sandbox is available, they run **unsandboxed** with
Miso's full environment and your OS permissions. The interpreter is `$SHELL`, or `/bin/sh` if
it is unset or empty; Miso does not fall back to another if it cannot start. Miso
supports Unix only.

Running commands show a bounded live output tail. On completion, timeout, or
cancellation Miso tries to terminate the command's process group. Detached
descendants and abrupt Miso termination can escape cleanup. Non-UTF-8 paths show as
reversible `unix-bytes:` hex values in approval text.

### The shell sandbox

The sandbox contains the model's shell calls. A `!` command you type runs outside it in
every mode, as in your own shell, so one that runs a file the model wrote (`!make`, a git
hook) gives that file your full permissions.

Permissions decide whether a command runs: [rules](#shell-permission-rules), then `/auto`,
then you. The sandbox limits what an allowed command can do. `[sandbox] mode` is one of:

- `on` (default): allowed commands run in the sandbox. The older value `prompt` means the same.
- `off`: allowed commands run unsandboxed.

Inside the sandbox a command can write only in the Workspace Root, `/tmp`, `TMPDIR`,
`~/.cache`,
`~/Library/Caches` and cargo's registry, git checkouts and lock files. When the folder is a git
checkout, it can also write every other checkout of the repo (the main checkout and each linked
worktree, wherever they are), so **a command can change your other worktrees**. Bare repos,
submodules and separate git dirs add nothing, and your home folder is never added. A worktree
added while a session runs is covered from the next one, unless it lies inside a folder that is
already writable; there its `.git` file is not yet read-only. In every writable checkout,
`.git` (and for a worktree its `gitdir:` target and the git common dir) and `.miso/` are read-only,
as is the folder git runs hooks from (`core.hooksPath`). A missing `.git/`, `.miso/` or hooks
folder cannot be created, so `git init` needs an unsandboxed request (on Linux an empty one may
appear, and it hides a real one created later until the root restarts). The root and its parent
directories under a writable root such as `/tmp` cannot be renamed.
If git cannot say where the hooks folder is (git is missing for the daemon, or the config is
broken), sandboxed commands can write only a private temp folder and `write` and `edit` are
refused. The error says what to check, and Miso asks git again on the next call.
The `write` and `edit` tools refuse the same paths inside the folder in every mode
(`.git` and `.miso` in any letter case); use the shell tool, with `unsandboxed` when a sandbox is active. While a sandbox is active, Miso's own git calls (branch, diff, file search) run only in a trusted folder and never look above the root, so a repo planted in a parent folder cannot run code through them; a git command you run yourself in a parent folder is not covered. It has no
network except localhost in a trusted folder (on macOS the host's loopback, so local services are
reachable; on Linux a private one, so they are not). Pathname Unix sockets are blocked on both
backends; use `unsandboxed` for a tool that needs one, while loopback TCP and
stream/seqpacket `socketpair` IPC work (Linux allows only those socketpair types). It can read the whole filesystem
except `~/.ssh`, `~/.aws`, `~/.gnupg`, `~/.netrc`, `~/.config/gh`, `~/.kube`,
`~/.docker`, the directory of Miso's auth file and the Daemon's runtime directory, so files such as
`~/.npmrc`, `~/.git-credentials` and Miso's session store stay readable. On Linux
`$XDG_RUNTIME_DIR` is also hidden when set. Environment variables named `*_KEY`, `*_TOKEN`,
`*_SECRET`, `*PASSWORD*` or `AWS_*`, and `SSH_AUTH_SOCK`, are removed. The `read`,
`write` and `edit` tools are not sandboxed.

A sandboxed command that needs more (`cargo fetch`, `npm install`, any git write
such as `git add` or `git commit`) fails with its own error. The model then retries with an
`unsandboxed` reason. That call is checked like any other: a rule from `miso.toml` or the
Session, or `/auto`, can approve it, and otherwise you are asked. The built-in default rules
never approve it. If allowed, it runs with your full access.

#### Folder trust

The write roots above apply only to a trusted folder. A folder with no saved decision
is untrusted, and Miso asks "Trust this folder?" at startup when a sandbox is active, or
on `/clear` when that turns the sandbox on.
In an untrusted folder the sandbox is read-only for shell calls: nothing is writable,
not the folder, the shared `/tmp` or your `TMPDIR`, and a write needs an `unsandboxed`
request. The one exception is a private temp dir: each call gets a fresh, empty one,
with `TMPDIR` pointing at it, removed when the call ends, so here-documents and scratch
files work (on macOS under zsh; macOS's bash 3.2 writes here-documents under `/tmp`, so
they fail there). There is no network at all, not even localhost. Secrets
stay hidden. This covers shell calls only: the `write` and `edit` tools prompt as before,
and `.miso/` config still loads. Your home directory and its parents, and `/`, are never trusted:
Miso does not ask, ignores a `trusted` entry for them, and the banner says so.

Run `/trust` to see the question again. For shell commands a change applies from the next
Session (`/clear` or a restart); if the Session has no turns yet, Miso starts a fresh one so
the answer applies at once. The approved [MCP servers](#servers-from-mcpjson) of the folder's
`.mcp.json` start or stop at once, or when the running turn ends. The decision is saved per folder in `miso.toml` (see
[`[projects]`](#misotoml)). A linked worktree or a moved folder is a different path, so
it asks again.

Linux needs `bwrap` on PATH and unprivileged user namespaces; Ubuntu 24.04
restricts them through AppArmor, so you may need to allow `bwrap` there. If the
backend is missing or fails its check, shell calls run unsandboxed and the startup
banner warns about it. The banner otherwise shows `sandbox: seatbelt (on)` or
`sandbox: bubblewrap (on)`, and the unsandboxed warning when the mode is `off`.
The banner is printed once, at startup, and shows the mode the session runs under then. A mode
saved in `/config` applies after `/clear`, `/reload` or a restart, which print no new banner in a
running Miso. Limits and design: [ADR-0018](adr/0018-os-native-shell-sandbox.md).

## How much detail to show

Ctrl+O switches between quiet and normal if you start in quiet.
If you start in normal or verbose, it switches between those two levels.
Press it again to return to your starting level.
Miso keeps your place and remembers what you opened at each level in the
main and Subagent transcripts separately.

| Level | What you see |
| --- | --- |
| `quiet` | Miso groups the work between answers and shows the thinking time and tool count for each group. Failed, denied, cancelled and interrupted calls get a line each. |
| `normal` (default) | Thinking text and a line per tool call. Identical calls in a row fold into one line with a count. |
| `verbose` | Thinking text and each call with its input and output, or its diff for `edit` and `write`. A `read` shows only its output. |

Miso shows thinking time, tool counts, input and output when available.

Click anywhere on a header marked
`▸` to open it. The header stays above the indented detail. Click the same
header marked `▾` to fold it again.

- In quiet, click `▸ Thought for 5s` to read the thoughts or `▸ 13 tools called`
  to see all 13 calls. Each section opens and closes independently. Each repeat
  gets its own header. Failed calls appear in the list while it's open and
  below the count while it's closed.
- In quiet and normal, click a call's arrow or its label to show or hide its
  input and output. If you fold the tool list and reopen it, Miso remembers
  which calls you opened.
- An open `read` call shows the first lines it read. One that failed shows its
  input and the error.
- An open `edit` or `write` call shows its result and a git-style diff of the
  file in place of its input. Miso cuts diffs over 64 KB. A call shows its input
  and output when it has no diff: one that failed, one from an older session,
  or a `write` over a file that is larger than 1 MB or not UTF-8.
- In normal, a folded header such as `▸ read(a.rs) ×4` opens all four calls.
  Click any of their headers to fold them again. In verbose, all calls already
  show their detail.

Opening detail holds the clicked row in place. Press Esc to follow new output
again. Dragging selects and copies text. Double-clicking a header toggles it
once and copies a word.

Use `miso --quiet` or `miso --verbose` to override the saved level for one
launch. Pick one flag. Either works with `--continue`, `--resume <session-id>`
and `--yolo`. The flags work only when you start or resume a conversation.
To set the default, choose **verbosity** on the General tab of
[`/config`](#the-config-prompt) or set `verbosity = "quiet"`, `"normal"` or
`"verbose"` in [`miso.toml`](#misotoml). The saved level applies the next time
Miso starts. `/reload` keeps the current level.

## The fullscreen transcript

Miso fills the terminal's alternate screen and scrolls the conversation itself,
the startup banner first, instead of writing it to the terminal's scrollback.

What you may be used to works differently:

- **Ctrl+C** is not a copy key: it cancels, clears or quits [as usual](#ctrlc-and-esc).
  Releasing a mouse selection copies it.
- **Copy** with your terminal's own shortcut needs its own selection: hold the
  bypass key (Shift in most terminals, Option in iTerm2) while you drag.
- **Your terminal's search and scrollback** do not hold the conversation. Use F3
  to find, and PageUp or the wheel to scroll.
- **Quitting** leaves an [exit summary](#sessions), not the conversation, unless
  `flush_on_exit` is on.

### Formatted answers

The assistant's answers are Markdown, and Miso draws it in your theme: headings
(which keep their `#`), emphasis, inline code, lists, quotes, rules, links as
`label (url)` and tables. Code blocks are coloured by the language on the
fence, and the fences are not shown. An unknown language or a very large block
is drawn plain. A table too narrow to read as columns is drawn as records, each
row a list of column names and values. HTML comments are hidden, an image shows
its alt text, and other HTML shows as written. A Thought line loses its inline
markers. Your messages and tool output are drawn as before.

### Scrolling, selecting and finding

Press PageUp or turn the wheel up to hold your place while new output arrives.
The row below the transcript reads `↓ Back to bottom`, or `New activity` once
more output arrives. Press Esc, click that row, scroll down to the end or send
a message to follow new output again. A page is the height of the view less
two rows. The wheel moves three rows at a time. Both the wheel and a click
work while a prompt is shown, unless it fills the screen, as a
[plan review](#review-a-plan) does; there the wheel scrolls the plan.

Normally the view follows again as soon as the last line comes into view.
[Opening a summary or call](#how-much-detail-to-show) holds your place even
when the whole conversation fits. Closing it at the bottom resumes following.
Pressing Enter in Find also keeps a held view in place on the last page.
If Miso crashes, the report is [printed in the shell](#warnings-and-logs).

A long Session opens at its end, and earlier turns load as you near them. A line
marks where turns are not loaded: `⋯ loading turns` while they come, or why they
could not, and your next scroll tries again. Hold PageUp to reach the first turn.
Turns far from the view are let go after a minute and load again when you return.
Copying a selection that spans such turns reads them first; Esc, or any key that
ends a mouse selection, cancels the copy and nothing is copied. Find loads the turns
around a match, and Esc still returns to where you were.

Drag in the transcript to select text. Double-click takes a word and triple-click
takes a line. Drag onto the transcript's first or last row to scroll while you
select. Releasing copies the text without gutters, padding or soft line breaks.

You can also drag across the rows below the transcript in one selection, including
the Composer, Status Bar, Mode Line and agent rows. Releasing copies the lines
as they appeared when you pressed the mouse button, including blank lines and
dividers. Each drag stays in the area where it started.

After a successful copy the highlight clears and the line under the Status Bar says
`Copied to clipboard`. If the copy fails, the highlight stays and that line says
why. What you selected does not change while output continues. Esc clears a
selection and does nothing else; any other key or a paste clears it and then does
what it always does. A resize keeps the selection, unless one of its ends is in a
table, which clears it.

A copy is the text as drawn, so `**` and other markup is not in it. List and
quote markers are kept, and a table is copied as a pipe table. For answers, the
clipboard of the machine Miso runs on also gets HTML, so that a rich-text app
there can paste the formatting. A selection of code alone, of one table cell, from
within one piece of inline code, or of your messages and tool output is plain
text only.

Over SSH and in tmux, Miso also sends the copy towards the terminal you sit at:
over SSH with the OSC 52 sequence, and in tmux through a tmux buffer (tmux's
`set-clipboard` must not be `off`), falling back to OSC 52 passed through tmux
(`allow-passthrough on`). Some terminals need clipboard access turned on for
OSC 52. The terminal and tmux get the text alone, never the HTML. If you run
ssh inside a tmux on your own machine, that tmux needs `set-clipboard on`. In a
tmux on your own machine, the plain text sent with OSC 52 may replace the HTML. At
most 100 kB is sent this way. `Copied to clipboard` means that the clipboard of
the machine Miso runs on took the text. Over SSH that is usually the remote
machine, so it does not say whether your own clipboard has the text, and a copy
over 100 kB does not reach it. `Sent to the terminal's clipboard` means that
only the terminal or tmux was given the text, and neither says whether it took
it. On Linux, what the machine's clipboard took outlasts Miso only if a
clipboard manager runs.

Miso captures the mouse. To use the terminal's own selection instead, hold its
bypass key while you drag: Shift in most terminals, Option in iTerm2.

To select with the keyboard, press Ctrl+Space. A cursor appears at the start of
the last row of text in view, and the line under the Status Bar lists the keys.
The arrows move it by character and by row, Home and End go to the start and
end of the line, and PageUp and PageDown move it a view less one row; the view
scrolls with it. Space sets the mark, or takes it away again, and everything
from the mark to the cursor, both ends included, is selected. Enter copies that
and leaves; with no mark it only leaves. Esc leaves and copies nothing. Other
keys and pastes do nothing until you leave, except Ctrl+C. What you read does
not change while output continues, and a prompt or a Modal takes the keys until
it closes. After a resize, a cursor in a table moves to the start of its row,
and a mark is cleared if it or the cursor was in a table. A mouse press leaves
and selects with the mouse instead. Some systems keep Ctrl+Space for themselves
(on macOS, switching input sources); bind `transcript.select` to another key
then.

To find text, press F3 and type in the row under the transcript. Find ignores case
and searches the whole Session. Matches on screen show at once. When you pause,
Miso searches the whole log, including tool calls and output that are closed, and
opens whatever hides the match you go to; Esc closes it again. This search counts
the stored text, so its count can differ from what is on screen: Markdown markup
is included, and a match that is not drawn shows the top of its item. A match can
wrap onto the next row. A line break ends it. Miso highlights all matches in view
and marks the current one in the accent colour. The count at the right shows its place among the
matches, such as `3/12`, the oldest being 1.
A trailing `…` or `searching…` means the search is still going on. `partial`
means Miso could not search the whole log, so only what is loaded was counted.
Ctrl+N and Ctrl+P reach the newest 1,000 matches; the count is still the total.
Ctrl+N moves to the next, newer match and Ctrl+P to the previous, older one.
Enter closes find and stays at the match, and the view holds there until you
follow again (a following view with no match keeps following); Esc closes it and
returns to where you were, following included. PageUp, PageDown, the wheel and
Ctrl+O still work, a paste goes into the query, and a mouse press on the text
closes find where it stands. Ctrl+C acts as usual.

A child's view works the same way and opens at its latest output; main keeps its
place while you visit it. Here Esc on a scrolled-up child returns to its latest
output first, and a second Esc returns to main.

## Approval prompts

When a tool call needs your approval, a panel replaces the Composer with one tab
per waiting call. A Subagent's calls name the Subagent that owns them. Each call
offers numbered options: **1 Allow once**, **2 Always allow** (only when Miso
can offer a [rule](#shell-permission-rules) for the command) and **3 Deny**. A call
that needs more than the [sandbox](#the-shell-sandbox) gives shows its reason and
`Needs: full access to your machine`. Deny
is always the last option, so it is option 2 when the call offers no rule. Each
choice takes effect at once, and approving starts the call. A call shows
`Sent; waiting for the agent` until the agent confirms. A command over 12 lines is
clipped; `V` unfolds it.

An [MCP](#mcp-servers) call shows its server, its tool and its arguments as formatted JSON, clipped
the same way, and its tab reads `server/tool`. **Always allow** for it allows that one tool for the
rest of the Session, never the whole server.

While the panel is shown it has the keyboard and the Composer is hidden; any open
picker closes. Your draft is kept and comes back when the panel goes. The panel also
appears over the `/permissions` page and a child's view. A key the panel does not
use answers nothing and starts the 300 ms wait below again, so typing, or a leader sequence
such as `<leader>1`, answers nothing unless you pause for 300 ms first. Enter acts only once the command as
shown (the first 12 lines of a longer one, plus the rules that Always allow
would store) has been drawn and 300 ms have passed since the last early Enter, digit
or arrow, so a repeated or held key cannot decide a call you have not seen. Enter
does not wait for lines past the 12th: press `V` to read them. Digits, arrows and
Tab act once the tab has been drawn, and Esc or Ctrl+C before that are the
Composer's own interrupt.

| Keys | Action |
| --- | --- |
| Up/Down, Ctrl-P/Ctrl-N | Move the highlight |
| `1`-`9` | Highlight that option |
| Enter | Confirm the highlighted option |
| Left/Right, PageUp/PageDown | Previous/next tab |
| Tab | Open or leave a note on the option |
| Home/End, Ctrl-Up/Ctrl-Down | Scroll the text |
| Esc | Leaves an open note first. Otherwise, on the root's approval, cancels the turn; on a Subagent's, denies its waiting calls (a repeat before they settle does nothing); on a question, dismisses it |
| Ctrl+C | The same actions at once, even with a note open |

A note on **Allow once** or **Always allow** reaches the assistant as
`User note: …` after the output; on **Deny** it is the reason. Notes are plain
text. Calls that a rule already allows are not shown.

When Auto Approval is turned on (with `/auto` or `auto_approval = true` and a
configured `decision_model`), a call that would prompt is reviewed by the
Decision Model instead: its tool row shows `reviewing…` and the prompt stays
hidden unless the Decision Model escalates, times out, or fails, in which case
the prompt appears with the reason above the command. With [Yolo Mode](#yolo-mode) on, only
a call yolo leaves waiting is reviewed.

## Watching children

While children run, the Agent List shows under the Mode Line, after a blank row:
`main` first, then one row per running child. `●` marks the agent you are viewing
and `○` the others. Each row has the agent name, its latest activity, then its
elapsed time and output tokens on the right. On a narrow terminal the activity is cut first.
A child waiting out a [rate limit](#rate-limits-and-overload) shows the wait in place of its
latest activity.
The list has at most six rows, `main` included; past that it scrolls to keep the highlighted
or viewed agent shown, and the last row is "+N more", counting the rest.
A prompt on a short terminal takes the rows first. Press
Down in an empty Composer (with no history left to recall) to give the list the
keys: a `❯` cursor highlights a row, starting on the agent you are viewing, and the Mode
Line reads `↑/↓ to select · enter to view`. Moving it does not change what you see or who
you write to until you press Enter. The list is hidden without children, so Down does nothing then.
You can also open `/agents` to choose any child, including finished ones.

| Keys | Action |
| --- | --- |
| Down (empty Composer) | Give the list the keys, with the cursor on the viewed agent |
| Up/Down (in the list) | Highlight the previous / next agent; Up from main returns to the Composer |
| Enter (in the list) | View the highlighted agent and move to its Composer |
| Any typing (in the list) | Move to the viewed agent's Composer; a typed character stays in it |
| Esc (in the list) | Back to the viewed agent's Composer |
| Up (in the root's Composer) | Recall history, as without children |
| Esc (viewing a child) | Back to the root |
| PageUp/PageDown | Scroll the child's transcript; reaching the bottom follows new output again |
| Enter (in `/agents`) | View the selected child |
| Ctrl+C (while viewing) | Stop that child (clears its draft first, and never exits) |

A prompt takes the keys from the list while it is shown, and the list has them back
once it is answered. When the list hides, because the last running child finished,
the keys return to the Composer.

While you view a child its transcript fills the screen above the Composer, the
Status Bar, the Mode Line and the rows, with the child's own working line above the
Composer. The view opens at the latest output and follows it until you scroll up;
scrolling back to the bottom follows again (see
[The fullscreen transcript](#the-fullscreen-transcript)). The Composer is the child's own, with the
placeholder `Message @name…`; the active Session does not change. Root output
continues while you view and appears once on return. Approval requests name their
owner and queue.

A child that finishes while you are not viewing it leaves the rows. A child you
are viewing keeps its row until you leave. Each finished assignment adds one line to
the conversation with its outcome (green completed, red failed, muted canceled or
interrupted). A failed one also says why, as does its row while you are viewing it; a narrow
terminal cuts the reason.

## Results and cancellation

Completed and failed runs deliver a result to the root. An idle root continues
automatically. A working root gets it with its next model call, as soon as the
tool calls already running settle: a result never cuts off a reply, a running
tool or an open approval or question, and results waiting together go in one
call. A cancelled run's result reaches a working root the same way, but never
starts an idle one: it goes with the next call. The result's line stays where it
arrived, and the root's later work appears below it.
"Completed" means the run ended normally, not that the assignment succeeded.
`subagent` with the action `stop` requests cancellation and returns at once
(`stopping`, or `idle` when the child was not running); cleanup may still be
running, and file changes are not undone. Cancelling the root stops all children
and suppresses automatic continuation. `/clear` also stops them, unless another
terminal or editor still has the Session open. `/quit` leaves them working.

Child transcripts stay inspectable after completion or restart. An interrupted
[ACP child](#reopening-an-acp-session) waits for explicit input. A native child cut off
by a restart or crash [continues](#after-a-restart-or-crash) its assignment. One
that cannot be reopened ends interrupted and the root carries on. An idle child
starts again only on a message from you or the assistant.

## File references

Type `@` at the start of the text or after whitespace to pick a file (or an agent
name). It searches every file it scanned and lists the best 50. Words match in any
order (`@picker tests`), and letters may have gaps. An exact path comes first, then
matches at the start of a word, then inside a word, then with gaps. Within each of
these groups, your [Picks](#picks) lead, then closer matches (filename matches
first), then Git-changed or untracked files, then recent ones. Hidden files come
last in their group unless the query starts with `.` or you have picked them.
Agents are listed above files, and `@./` searches files only. The picker respects
`.gitignore` and does not follow symlinks. Paths with spaces insert as `@"a b.rs"`.

Up and Down show the highlighted row in your draft. Tab fills in as much as the
best matches share, then shows each match in turn; Shift+Tab goes back. If only one
row matches, Tab accepts it. While files are still being scanned, Tab only shows
agents. Enter or a space accepts the row shown. Typing or Backspace continues what
you had typed, and Esc closes the picker and puts that back. Any other change, such
as a paste or a new line, keeps the row shown and closes the picker.

On submit, each valid `@path` sends that file's contents with your message (up to
2,000 lines). The text you see is unchanged. Total file content per turn is capped
at 256 KiB, and absolute paths and `..` are rejected. If any reference fails, the
whole message is rejected and its text restored. Mentioning a file again re-reads
it; unchanged content is not sent to the model twice.

### Picks

Miso remembers what you accept in the `/` and `@` pickers, and lists what you use
often and recently first. A Pick is Enter on a row, Tab that accepts the only
match, or a space that accepts a row or follows a Skill name or `/plan` you typed.
In `@`, a paste or new line over a shown row counts too. Agents are not remembered,
nor are `/clear`, `/quit`, `/exit`, `/restart` and `/yolo`.

Picks are kept in `command-picks.json` and `file-picks.json` in the state directory
(`$XDG_STATE_HOME/miso`, or `~/.local/state/miso`) and shared by every repository.
Delete a file to forget them.

## Checklist

The assistant keeps a per-Session checklist with `todo`, in any Mode and without
approval. Each item has a description (at most 1,000 characters) and a status:
`todo`, `in_progress` (at most one), or `done`. A list holds at most 20 items.

The checklist above the Composer shows progress and up to five items: active,
pending, then completed. **Ctrl+T** opens the full list with wrapped text,
and the Composer keeps focus and your draft.
Ctrl+T again returns to the short view. The checklist is read-only for you; ask the
assistant to change it. `--continue` and `--resume` restore it, and new Sessions
start empty.

## Questions

In any Mode, the assistant can ask several single-choice questions in one turn.
They appear in the same panel as [approvals](#approval-prompts), one tab per
question, with the same keys and the same rule about the keyboard: the panel has it
while shown, and your draft comes back when it goes. A session's approvals come before its
questions. Each question offers its options plus **None of the above**. Tab attaches
a note (including an alternative answer) to an option. Notes are plain text:
`/commands` and `@path` are not interpreted.

Enter confirms the highlighted option and moves to the next unanswered question
after the current one (it does not wrap back to earlier ones). You can go back
to an answered question and answer it again. When every question has an
answer, Miso sends them all at once; there is no review step and no skipping.
Highlighting alone records nothing.

Esc leaves an open note, then dismisses the whole call; Ctrl+C dismisses it at once. On a tab you already answered, the check mark shows the answer that will be sent; the highlight can move without changing it until you press Enter. Dismissing
sends no partial answers and does not cancel the turn; the assistant gets a declined
result and continues. If the agent refuses the reply, the panel reopens with the
error and keeps your answers.
History shows each answer and note, and marks dismissed and interrupted questions.
A question still waiting when Miso restarts is asked again when you next open the
Session, without the answers you had not sent.

Limits per call: 10 questions with up to 10 options each; question text 2,000
characters, option labels 120, descriptions 500, IDs and headers 64. Oversized
requests return an error so the assistant can shorten or split them.

# Configuring Miso

Everything Miso reads lives in the files below. Nothing else needs editing.

## Where Miso reads configuration

```
$XDG_CONFIG_HOME/miso/            (else ~/.config/miso/)
├── miso.toml                     settings, permission rules, tool limits
├── AGENTS.md                     personal Instruction File
├── prompts/                      Mode Prompts
│   ├── code.md                   replaces the built-in code prompt
│   ├── plan.md                   replaces the built-in plan prompt
│   └── <mode>.md                 a custom Mode
├── agents/
│   └── <agent>.md                personal agent definitions
└── sessions/                     written by Miso, not configuration

~/.agents/skills/<skill>/SKILL.md           personal Skills

<git root>/AGENTS.md                        project Instruction File
<nearest dir above launch dir>/AGENTS.md    nearer project Instruction File
<workspace root>/.miso/agents/<agent>.md    project agent definitions
<git root .. launch dir>/.agents/skills/<skill>/SKILL.md   project Skills
```

Precedence, highest first:

- **Settings:** an environment variable, then `miso.toml`, then the built-in default.
- **Instruction Files:** concatenated, not overridden; see [Instruction files](#instruction-files).
- **Mode Prompts:** a file in `prompts/` replaces a built-in of the same id.
- **Agent definitions:** `.miso/agents/` over `agents/` over the built-in `general`.
- **Skills:** nearer to the launch directory over farther; `~/.agents/skills/` is farthest.

Prompts, agent definitions, skills and Instruction Files are loaded once at
startup; restart Miso after changing them (skill bodies are re-read at each
invocation).

Agent definitions and skills share one frontmatter format: YAML between `---`
fences, or TOML between `+++` fences.

## miso.toml

Miso reads `$XDG_CONFIG_HOME/miso/miso.toml`, or `~/.config/miso/miso.toml` when
`XDG_CONFIG_HOME` is unset. A default file is created on first run.

```toml
model = "openai/gpt-6.2-sol"     # a Model ID: <provider>/<model>
reasoning_effort = "medium"      # low | medium | high; omitted sends none
mode = "code"
theme = "catppuccin"
log_level = "info"
file_reference_git_timeout_ms = 2000
decision_model = "openai/gpt-6-luna" # optional Model ID for automated approval review
auto_approval = false            # default for new sessions; requires decision_model
spinner_verbs = ["Cooking", "Hyperspacing"]  # see below
verbosity = "normal"             # quiet | normal | verbose
cursor = "block"                 # block | bar | underline
cursor_blink = true              # false keeps the cursor steady
flush_on_exit = false            # quitting prints the transcript to the shell
update = "ask"                   # auto | ask | off; see Updates

[permissions]
shell = ["cargo test *", "npm run *"]
read_roots = ["~/code/other-repo"]
mcp = ["docs/*", "github/get_issue"]   # see MCP servers

[keybinds]
leader = "ctrl+x"               # see Keybindings

[sandbox]
mode = "on"                     # on | prompt | off; applies on restart

[projects."/home/me/code/app"]
trust = "trusted"               # trusted | untrusted; written by the trust prompt and /trust

[agents]
max_concurrent = 128

[tools.limits]
read_output_bytes = 51200        # every limit is optional; see below

[mcp.servers.docs]               # an HTTP server; see MCP servers
url = "https://mcp.example.com/mcp"
headers = { Authorization = "Bearer ${DOCS_TOKEN}" }

[mcp.servers.github]             # a stdio server
command = "github-mcp-server"
args = ["stdio"]
env = { GITHUB_TOKEN = "${GITHUB_TOKEN}" }
tools = ["get_issue", "search_code"]
```

**Projects.** `[projects."<absolute path>"] trust` records the Directory Trust decision
for one folder (the canonical path of the Workspace Root). `trusted` gives the shell
sandbox its write roots; `untrusted`, or no entry, makes it read-only (see
[Folder trust](#folder-trust)). A hand-edited `trusted` for your home directory or a
parent of it is ignored, and entries with a relative path or an unknown value are
skipped. `mcp_json` records whether a root's `.mcp.json` may start servers (see
[Servers from `.mcp.json`](#servers-from-mcpjson)). A hand edit of `mcp_json` applies to open
and new Sessions after `/reload`, or after a Daemon restart (`/exit`, then start Miso again).

**Removed keys.** `api_key`, `endpoint`, and `modes` are rejected with a message
saying what replaced them. `fullscreen` is ignored and logs the same unknown-key
warning as any other key Miso does not know (see
[Warnings and logs](#warnings-and-logs)), since Fullscreen Mode is the only mode
([ADR-0024](adr/0024-fullscreen-mode.md)). Miso rewrites your config file only when you save a
setting in [`/config`](#the-config-prompt), and then keeps its comments and layout.

### Spinner verbs

While a turn works, the row above the Composer reads
`⠋ Fermenting… (16s · ↓ 886 tokens)`: a verb, the time since the turn began and
the output tokens it has produced so far. The count is an estimate from the
streamed text until each model call ends, then exact; it is left out when it is
0. `spinner_verbs` sets the verb:

```toml
spinner_verbs = true                         # default: a built-in list of 100 verbs
spinner_verbs = false                        # no verb: ⠋ working... (16s)
spinner_verbs = ["Cooking", "Hyperspacing"]  # your own words
```

A verb is picked once per turn and kept until the turn ends, steering included.
In a list, blank entries are dropped, a trailing `…` or `...` is stripped and
`…` is appended when the verb is shown. An empty list, or one with only blank
entries, behaves as `false`. Any other value fails config loading with a message
naming `spinner_verbs`. Only `miso.toml` sets it; `/config` does not.

### Environment variables

Environment variables override scalar settings: `MISO_PROVIDER`, `MISO_MODEL`,
`MISO_THEME`, `MISO_LOG_LEVEL`, `MISO_REASONING_EFFORT`. `RUST_LOG` overrides
`log_level`.

`decision_model` sets an optional `<provider>/<model>` Model ID used for
automated approval review. `auto_approval` (default `false`) enables automated
approval review as the default for new sessions; if `auto_approval = true` is
set without `decision_model`, new sessions start with Auto Approval off and show
the error "auto_approval disabled: set decision_model".

[`verbosity`](#how-much-detail-to-show) sets the starting level. It defaults to
`normal`.

`cursor` (default `block`) is the shape of the text cursor: `block` fills the cell, `bar` is a
thin line before the character and `underline` a line under it. `block` and `underline` are in
the theme's accent colour; `bar` is your terminal's own cursor, in the terminal's cursor colour.
`cursor_blink` (default `true`) makes it blink.

`flush_on_exit` (default `false`) makes quitting print the fullscreen transcript
to the shell, ahead of the [exit summary](#sessions). It is read at quit, so a
value saved in `/config` during the run counts.

`[sandbox] mode` (default `on`) sets how shell calls are sandboxed; see
[The shell sandbox](#the-shell-sandbox). An unknown value logs a warning and uses
`on`. A change applies on `/clear`, `/reload` or restart.

### Warnings and logs

**Logs** go to `$XDG_STATE_HOME/miso/miso.log`, or `~/.local/state/miso/miso.log`.
Skipped permission rules and read roots are logged there as warnings, and so is a key in
`miso.toml` that Miso does not know. An [MCP server's](#mcp-servers)
stderr is logged there too, one line at a time, tagged with the server's name.

At `trace` level (`log_level = "trace"` or `RUST_LOG=miso=trace`) the log also holds
the body of every provider request, which is the whole conversation and the
system prompt. Headers and credentials are never logged. Turn it on to see
exactly what the model was sent. Calls to `claude-agent` are not logged: its prompts go
to `claude` over stdin and are not recorded.

Prompt files, agent definitions and skills that Miso skips are reported as
warnings in the startup banner and in the log. Skipped Instruction Files are
logged only.

A crash of [the fullscreen transcript](#the-fullscreen-transcript) is printed in
the shell once the terminal is restored: the thread, the message and where in the
code it happened, with a backtrace when `RUST_BACKTRACE=1` is set. It is logged
as an error too. If only a background part of Miso crashes, the UI keeps running
and the report is printed when you quit. A forced exit prints nothing, but the log
still has the report.

### Tool limits

`[tools.limits]` bounds tool workloads. Every value must be positive and omitted
values use these defaults. Byte limits count bytes; `read_line_chars` and
`projection_tool_output_chars` count Unicode characters.

```toml
[tools.limits]
arguments_bytes = 1048576
calls_per_turn = 4096
concurrent_tools = 128
edit_source_bytes = 10485760
edit_result_bytes = 10485760
skill_source_bytes = 51200
materialization_output_bytes = 262144
read_source_bytes = 10485760
read_output_bytes = 51200
read_lines = 2000
read_line_chars = 2000
write_content_bytes = 1048576
shell_command_bytes = 4096
shell_default_timeout_ms = 120000
shell_max_timeout_ms = 600000
shell_drain_timeout_ms = 2000
shell_output_bytes = 4096
shell_live_output_bytes = 2048
shell_live_output_lines = 10
progress_queue_capacity = 16
progress_text_bytes = 2048
progress_data_bytes = 16384
scheduler_signal_capacity = 32
projection_tool_output_chars = 24000
```

The default shell timeout must not exceed the maximum. `concurrent_tools` is the
shared execution limit across the root and all children. Approval and admission
waits use no execution slots. `calls_per_turn` and `materialization_output_bytes`
also budget `@path` reads and explicit skill loads.

### The Config Prompt

`/config` opens the Config Prompt in the prompt band, in place of the Composer, with
five tabs. The first four are forms of `field: value` rows over `miso.toml`. The last lists
your [MCP servers](#the-mcp-tab); `/mcp` opens the prompt on it.

| Tab | Fields |
| --- | --- |
| General | `theme`, `agents.max_concurrent`, `log_level`, `file_reference_git_timeout_ms`, `flush_on_exit`, [`verbosity`](#how-much-detail-to-show), `cursor`, `cursor_blink`, [`update`](#updates) |
| Model | provider (with its credential status), `model`, `reasoning_effort`, `mode` |
| Permissions | `[permissions]` `shell` rules and `read_roots` (each with `+ Add` and `Remove`), `auto_approval`, `decision_model`, `[sandbox]` `mode` |
| Tools | the 24 `[tools.limits]` values |
| MCP | the [MCP servers](#the-mcp-tab) and the repo's `.mcp.json`, with what you can do to each |

| Keys | Action |
| --- | --- |
| Left / Right, Tab / Shift+Tab | Previous / next tab |
| Up / Down, Enter | Choose a row. On a list field Enter shows its values; on a number field or `+ Add` it opens an inline editor |
| Esc | Back one step (editor, then values, then the form), then close the prompt |

Invalid input in the editor shows an error under it and saves nothing. A choice is
saved at once, keeping the file's comments and layout, and the form returns. If the
save fails, the tab shows a `Not saved: ...` banner.

The form shows the saved defaults in `miso.toml`, which can differ from this run
after `/model`, `/theme` or `/mode`, and from a resumed session. Theme,
cursor, model, mode and reasoning effort apply at once. Max agents, log level, git timeout,
the permission lists and the tool limits apply on restart; the sandbox mode also applies on
`/clear` or `/reload`, verbosity the next time miso starts, and `flush_on_exit` at quit. The daemon acts on a new
`update` value within an hour. A field
whose environment variable is set (for example `MISO_THEME`, or `RUST_LOG` for `log_level`) is locked
and read-only: its row says `set by VAR` and the tab shows a banner.
`/theme`, `/model` and `/mode` save their pick as the Saved Default. If an env var locks the key (mode has no env lock) or no config is loaded, the pick applies for the session only and nothing is saved or reported. Shift-Tab mode cycling and `/plan` stay session-only.
`/permissions` and `/agents` are separate: `/permissions` opens the permissions page
and `/agents` the child agents picker.

## Instruction files

Miso loads `AGENTS.md` files at startup and appends them to the prompt for each
Session. They stay out of Session history. Miso assembles the instructions in this order.

1. The active Mode Prompt for main or the [Subagent instructions](#subagents) for a child
2. `AGENTS.md` beside `miso.toml` (global: `$XDG_CONFIG_HOME/miso/AGENTS.md`, else
   `~/.config/miso/AGENTS.md`)
3. `AGENTS.md` at the Git repository root
4. The nearest `AGENTS.md` above the launch directory, if different from the root

An Instruction File that cannot be read is skipped and logged (no banner warning).

## Modes

A Mode chooses the system prompt for main's future provider calls. Resuming a Session
uses your configured Mode, except that work
[cut off by a restart](#after-a-restart-or-crash) continues in the Mode it ran in.

- `code` (default): coding behavior.
- `plan`: planning only. Only the `plan` tool can write a draft. The `write` and
  `edit` tools are unavailable. An MCP tool is offered only when its server marks it
  read-only, and its calls still need approval.

Set the startup Mode with `mode = "plan"`; use `/mode` to pick one at runtime, or
Shift+Tab to cycle.

**Mode Prompts** are Markdown files in `prompts/` beside `miso.toml`:

- Only direct `.md` files are read. The filename stem is the Mode id; the label is
  the file's first `# ` heading, else the id.
- `prompts/code.md` and `prompts/plan.md` replace the built-in `code` and `plan`
  prompts. Any other file adds a custom Mode.
- Custom Modes get the Code tools except for `plan` (see [Tools](#tools)).
- `prompts/` and the files in it may be symlinks.
- A prompt file that cannot be read or is invalid is skipped with a warning (see
  [Warnings and logs](#warnings-and-logs)). Startup fails only when `mode` names a
  Mode that is not available ("unsupported mode").

````markdown
<!-- ~/.config/miso/prompts/review.md, then: mode = "review" -->
# Review

Review the code for correctness, maintainability, and missing tests.
````

### Review a plan

Miso plans in Plan Mode, writes the plan to a file and shows it to you before
building anything.

**Start planning** in any of these ways:

- `/plan` switches to Plan Mode. `/plan <task>` also sends the task, to main even
  while you view a Subagent. Both last for this Session only, and `<leader>p` does
  the same as `/plan`. Typing a space after `/plan` closes the command picker and
  keeps the text, so one Enter sends `/plan <task>`, and `@` file references,
  paste and Shift+Enter work in the task as in any message. A task that is itself
  a built-in command, such as `/plan /clear`, is refused. If you have a Skill
  named `plan`, reach it with `/skill:plan`.
- Pick Plan with `/mode` or Shift+Tab.
- Ask for a plan in Code Mode. The model then switches by itself; if it thinks a
  change needs a plan and you haven't asked, it asks you first. A custom prompt
  replaces the whole built-in prompt, including that guidance.

`miso -p "/plan ..."` is refused, as is `/plan` in [`miso acp`](#using-miso-from-an-editor-acp),
and neither can show a review.

In Plan Mode the model has no `write` or `edit` tool. It can still run shell
commands, under the same permission rules as in any Mode, to search and read
history. The prompt tells it not to change files that way, but a command you allow
can.

**The draft.** Only the root agent can call `plan`. It writes the draft once
(`write`), then changes it in place (`edit`); the transcript shows `WritePlan` and
`UpdatePlan` lines with the file name, and no plan text. Drafts live in
`~/.miso/plans/<project>/` and hold up to 1 MiB of UTF-8 Markdown. Resuming a
Session restores its draft. After you approve a plan, the next one gets a new file.
Until then the Session has one draft: starting another plan replaces it, with any
edits of yours, so copy the file first if you want to keep it.

**The review.** When the model asks for approval, the review takes the whole
screen: the rendered plan from the top, then **Approve** (preselected), **Approve
and clear context** and **Revise**.

If you send a message while the model drafts, no review opens yet: the model gets
your message first, and asks for approval again after it.

| Key | Action |
| --- | --- |
| Up / Down | Move between the choices; in typed text, through its rows first |
| Enter | Take the highlighted choice |
| `1` / `2` | Approve / Approve and clear context, while Revise isn't highlighted and no text is typed |
| `3` | Highlight Revise, under the same condition |
| Any other text, a paste, Backspace and the other editing keys | Go into your text and highlight Revise |
| Shift+Tab | Approve, keeping the context, with the text you typed; does nothing without text |
| Ctrl+Up / Ctrl+Down, wheel | Scroll the plan by three rows |
| PageUp / PageDown | Scroll the plan by a page |
| Home / End | Top / bottom of the plan, while Revise isn't highlighted |
| Ctrl+G | Open the plan in your editor |
| Esc, Ctrl+C | Dismiss the review |

Enter, `1`, `2` and Shift+Tab work only after a second without a key. Until then
every key except those that scroll starts the second again, so a held key or the
end of a message you were typing can't approve: the text lands on Revise, and
Enter sends it once you have paused for a second. After that you can type and
press Enter without waiting, but moving up out of typed text starts the second
again, and so does a key that does nothing here, such as the leader key. The
editing keys follow your `editor.*` and composer bindings; the others are fixed,
and Ctrl+G belongs to the review even if you bound it to something else.

- **Approve** continues in Code Mode with the conversation.
- **Approve and clear context** moves only your terminal to a new Code Session in
  the same workspace, which starts with the approved plan and your note. It keeps
  Yolo Mode and Auto Approval as they are now, without saving them to `miso.toml`;
  if Auto Approval can't run there, it stays off and the Session says why. The
  conversation, checklist and Session permission rules don't carry over. Other
  terminals stay in the original Session. If the new Session can't start, you stay
  in the review and can try again. A build that a restart of Miso cuts off
  continues by itself in Code Mode. If the plan doesn't reach the model because you
  stopped the build or its first call failed, it waits under **Plan approved** and
  goes with your next message, or one already queued; nothing else sends it, also
  after a restart. It goes in the Mode the Session is in then, and a resumed
  Session opens in your default Mode.
- **Revise** sends what you type back to the model, which stays in Plan Mode with
  the same draft. Just type, or highlight it first; Shift+Enter starts a new line,
  and empty text isn't sent.
- **Esc** ends the turn and drops any text you typed. The draft stays active and
  the Mode stays Plan.

**A note with your approval.** Type on the Revise row, move to an Approve choice
and press Enter, or press Shift+Tab from any row. The model reads the note after
the plan; the file doesn't change. Both Approve rows end in `· with this feedback`
while there is text. Typing or pasting on an Approve choice goes into the text
too. Notes and revisions can be up to 32,000 characters.

Once approved, the transcript keeps the whole plan under **Plan approved**, with
your note.

**Edit it yourself.** Ctrl+G opens the file in `$VISUAL`, else `$EDITOR`, else
`vi`, as set when Miso started. When the editor closes, the review shows the file
as it is now. An editor that returns at once must be told to wait, for example
`export VISUAL="code --wait"`. An editor started through an interactive zsh
(`zsh -ic '...'`) keeps the terminal, which stops or ends Miso; put `; true` inside
the command zsh runs, as in `zsh -ic 'nvim "$@"; true' zsh`, or use a script. If
the editor can't start or exits with an error, the review stays open and says
why.

**What changed.** When a later review shows a different version of a plan this
terminal has already shown, a coloured bar marks the lines that are new or changed,
in their text or only their formatting, such as newly struck-through text.
Removed text isn't shown, and a terminal that hasn't seen the plan marks nothing.

**Nothing is hidden.** The model gets the plan's source, so the review shows all of
it. A block that rendering would cut, such as one with an HTML comment or a link
title, shows as its source, and a code block's language word is drawn above it.
Characters that draw nothing or move what follows, such as zero-width and direction
characters, show as escapes like `\u{200B}`. A tab draws as spaces, CRLF as a line
end, and the emoji style selector is left out. Emphasis keeps its marks, such as
`*this*`, except ordinary `**bold**`.

Only a choice in the review approves a plan. Chat replies, Auto Approval and Yolo
Mode cannot. Miso rereads the file before building: if it changed, you see the new
text and decide again, and if it is missing, unreadable or too large, Miso returns
to planning with the error; a note you typed isn't sent. Approving keeps the file
on disk. Switching to Code by
hand also stops planning.

## Subagents

Ask the assistant to delegate independent work, or mention a definition with
`@general` or `@reviewer`. The assistant writes each assignment and launches it
with the `subagent` tool; mentioning a name does not launch anything by itself. Children
share the workspace and can change files. Same-file mutations are serialized, but
logically conflicting edits are not prevented.

`agents.max_concurrent` (default `128`, excluding the root) must be positive.
Further launches fail rather than queue. The built-in `general` inherits the
current provider, model, reasoning effort, Mode, allowed tools, and loaded
`AGENTS.md`. Each child starts with fresh context, without the root's conversation, and
works through one Assignment at a time. Children cannot launch children or use `question`.

An [ACP Subagent](#delegating-over-acp) runs its own tools. The rules below
for shell commands, file access and skills apply to native children.

Every native child starts with Miso's built-in `subagent.md`. Miso appends the role
instructions from the [custom agent](#custom-agents) body, if present, then the
planning-only restriction in Plan Mode, then the loaded [instruction files](#instruction-files).
The parent's configured Mode Prompt stays with main.

The `subagent` tool takes an `action`:

- `start` (`agent`, `description`, `prompt`) begins an assignment and returns the
  child's `agent_id` at once. The result arrives on its own.
- `message` (`agent_id`, `prompt`) sends plain text to an existing child, so it keeps
  its context: `/clear`, `!ls` or `@file` in it is just text. A running child takes it at its
  next safe point (`steered`); an idle one, including one from a resumed Session,
  begins a new assignment on it (`started`). If the child has just finished, the call
  waits for main to record that result first. A message that cannot be delivered is
  refused with the reason.
- `stop` (`agent_id`) ends a running child's current assignment and keeps its context
  (`stopping`); an idle child is left as it is (`idle`).

An input that belongs to another action is an error naming it. A child is never
offered the `subagent` tool. The tool has no action that runs a shell command;
only you can run one in a child, with `!cmd` in its view (below).

To message a child yourself, view it and type in its Composer. Your text goes to
it as you wrote it, with `@file` references and skills working there when the
child's agent definition allows `read` (for files) or `skill` (for skills), and
main's transcript shows a `subagent` call marked as yours. A `!cmd` there runs in
the child without approval or sandbox, in any Mode. It joins the child's open assignment or
opens one, the child answers its output, and main's transcript shows the
command, not its output. Stopping the child kills the command and keeps its
partial output. Built-in commands such as `/clear` or `/model` typed in a
child's view act on main's Session, not the child's.

### Progress nudges

Every native Subagent, including a custom agent, gets guidance to use what it has
learned, change course when stuck and report blockers to main.

Every five minutes of model streaming time, Miso checks progress just before
the Subagent continues after its tools settle. Tool waits don’t count. Miso
adds a **Progress Nudge** to the next model request when either pattern appears.

- The Subagent has editing tools available and has spent 20 active minutes
  without attempting `edit` or `write`.
- Four or more of its last 20 tool calls successfully wrote a full file to
  the same resolved path with `write`.

Changes made through `shell` don’t count as edits or writes. Miso nudges once
per pattern. Another rewrite nudge requires four fresh writes. Steering or a
new Assignment resets the checks. Miso logs the nudge locally. The check makes
no extra model call and never stops the Subagent.

### Custom agents

Agent definitions are Markdown files, loaded once at startup from `agents/` beside
`miso.toml` (personal), then `.miso/agents/` in the workspace root (project).
Either location can override `general`.

- Only `.md` files are read; directories are skipped.
- Personal `agents/` follows symlinks. `.miso/agents/` refuses symlinks.
- A project definition that overrides an existing name wins, and Miso warns about it.
- Invalid files are skipped with a warning (see
  [Warnings and logs](#warnings-and-logs)).

```markdown
---
name: Reviewer
description: Review code for correctness
color: purple
tools: [read]
---
Review the assignment for concrete correctness problems. Explain each finding.
```

Frontmatter keys are exactly `name`, `color`, `description`, `provider`, `model`,
`reasoning_effort` and `tools`. An unknown key rejects the file (it is skipped).

- `description` and a non-empty body are required.
- `name` is the identity for mentions and display (case preserved); otherwise the
  filename stem is used. Either must be 1-64 ASCII letters, digits, `-` or `_`.
- `color`: `red`, `blue`, `green`, `yellow`, `purple`, `orange`, `pink`, `cyan`.
  Without it Miso picks a stable theme color from the name.
- `provider`, `model`, `reasoning_effort`, and `tools` override inherited settings.
  - A bare `model` (no provider prefix) inherits the parent's provider.
  - A combined `provider/model` ID pins that provider, whatever the parent uses.
    A definition written before Model IDs with `model: openai/gpt-5.5` and no
    `provider` used to inherit an OpenRouter parent; add `provider: openrouter` to
    keep that.
  - An agent definition `model: vendor/model` now pins the provider `vendor`. For an
    OpenRouter model, write `openrouter/vendor/model` or set `provider: openrouter`.
  - The legacy `provider` key plus a bare `model` also pins that provider;
    overriding `provider` requires `model`.
  - `tools` is a YAML list of Miso tool names from the [Tools](#tools) table:
    `read`, `write`, `edit`, `shell`, `skill`, `todo`, `question`. MCP tools are listed by their
    `mcp__<server>__<tool>` names; a list that names none leaves them all out. It can only narrow
    the root's permissions, and a child is never offered `subagent`, so naming it, or the earlier
    `spawn_agent` and `stop_agent`, changes nothing.
- The body adds role instructions to the shared Subagent guidance.
  Later changes to the root's settings do not affect a running child.

Agent names appear before files in the `@` picker. `@Reviewer` means the agent; use
`@./Reviewer` for a file with that name.

See [Watching children](#watching-children) and
[Results and cancellation](#results-and-cancellation) for how children run.

## Skills

A skill is a directory with a `SKILL.md`. Miso finds direct packages in
`~/.agents/skills/` and in `.agents/skills/` from the Git root down to the launch
directory (or only the launch directory outside Git). Symlinked packages work;
nested packages are not searched. `SKILL.md` frontmatter is YAML between `---`
fences or TOML between `+++` fences. Invalid skills are skipped with a warning
(see [Warnings and logs](#warnings-and-logs)).

```markdown
<!-- .agents/skills/review/SKILL.md -->
---
name: review
description: Review code for correctness and missing tests.
user-invocable: true
disable-model-invocation: false
argument-hint: <path or review focus>
---
Read the relevant code and tests. Report concrete defects with file references.
```

- `name` must match the directory: 1–64 lowercase letters, digits, or hyphens, with
  no leading, trailing, or doubled hyphens. `description` is required, at most
  1,024 characters. The two flags default as shown; `argument-hint` is display
  text, shown in the [Composer](#the-composer); other fields have no effect.
- Nearer definitions override farther ones of the same name. An invalid winning
  package blocks that name instead of falling back.
- Invoke with `/review arguments` or `/skill:review arguments`. Completion lists
  eligible skills with descriptions and hints, and selecting one fills the Composer
  for editing. Built-in commands win name collisions; use `/skill:name` then. The
  model can also load eligible skills with the `skill` tool.
- `user-invocable: false` disables slash invocation. `disable-model-invocation:
  true` hides the skill from the model and rejects its loads.

Arguments are plain text. They are not interpolated or run as shell commands.
`@path` references in an explicit invocation are prepared with the skill; if
preparation fails, your whole input is restored. A failed model-requested load
returns an ordinary tool error.

Each invocation stores its full result in the Session, and resuming replays the
stored instructions even if the package changed or vanished. Skills never change
the Mode or grant write, edit, or shell permission. Supporting files can be read
with `read` using paths resolved against the package directory, even in Plan Mode.

The catalog is fixed at startup: restart after adding, renaming, or changing a
skill's metadata. Body edits apply to the next invocation without a restart.
`skill_source_bytes` (50 KiB default) bounds the whole file; oversized skills are
rejected, not truncated.

## Providers and models

A **Model ID** starts with a provider and a slash, followed by the model, for example
`openai/gpt-6.2-sol` or `openrouter/moonshotai/kimi-k3`. Only the first segment names
the provider. `model` in `miso.toml`, `MISO_MODEL` and an agent definition's `model`
all take a Model ID.

An [ACP profile](#running-an-external-agent) gets its model choices from the CLI.
For HTTP providers, `/model` and `/config` read the [models.dev](https://models.dev)
cache at startup and on `/reload`. Before the first fetch, `/model` lists the active
model and extra `models` from configured HTTP profiles. The full list appears
after the next `/reload` or restart. You can enter a provider's Model ID in the
file, environment or agent definition even when the cache lacks it.

| Provider | Set up with |
| --- | --- |
| `openai` | `miso auth openai`, or `OPENAI_API_KEY` |
| `openrouter` | `miso auth openrouter` or `OPENROUTER_API_KEY` |
| a configured HTTP profile | a `[providers.<name>]` entry and the environment variable named in `credential` |
| an [ACP profile](#running-an-external-agent) | a trusted CLI command in `miso.toml` and the CLI's own login |
| `claude-agent` | install [Claude Code](https://code.claude.com/docs) and run `claude auth login`; see [Claude plans](#claude-plans) |

`miso auth logout <provider>` removes a saved credential for `openai` or `openrouter`. Environment variables are unaffected.

Miso keeps its credentials in `$XDG_DATA_HOME/miso/auth.json`. Without `XDG_DATA_HOME` that is
`~/.local/share/miso/auth.json` on Linux and `~/Library/Application Support/miso/auth.json` on
macOS. Earlier versions ignored the variable on macOS: if you set it there, move the file to the
new place.

`openai` uses your ChatGPT login (OAuth) when one is stored and otherwise falls
back to `OPENAI_API_KEY`. It also falls back to the key when the stored login is
unusable or cannot be refreshed, and logs a warning.

Which models a ChatGPT login may use depends on your ChatGPT plan, and `/model` lists them all. If
yours does not include the one you picked, the error says so: pick another, such as
`openai/gpt-6-luna`.

**Older configs still work.** `provider` plus a bare `model` (and `MISO_PROVIDER` with `MISO_MODEL`) give the same provider and model as before. The provider names `openai_oauth` and `openai_api_key` are accepted as aliases of `openai`. `openai_api_key` no longer means "API key only": a stored ChatGPT login is used before `OPENAI_API_KEY`; to use the key instead, run `miso auth logout openai`. A `model` that already starts with `openai/` or `claude-agent/` is not doubled. A `model = "<vendor>/<model>"` whose provider is not configured fails config load with an error naming the provider. Only a model without a `/` falls back to the default provider (`openai`). A bare model name that contains a `/` is accepted when the `provider` key names its provider. With a legacy `provider` key in `miso.toml`, `MISO_MODEL` is read as a bare model for that provider.

### Rate limits and overload

When a provider refuses a call with HTTP 429 (rate limit), 503 or 529
(overloaded), Miso waits and sends it again until it is accepted or you stop it.
Every agent using that model shares a pause that starts at 1s and doubles to
60s on repeated refusals. Miso extends the pause if the provider asks for
longer. A valid `retry-after-ms` in whole milliseconds takes priority over
`retry-after` in seconds or as an HTTP date.

Each waiting call adds its own random delay from zero to half the pause or
5s, whichever is greater. For a 34s pause, calls retry after 34–51s.
An `x-should-retry: false` header or a request to wait more than 5 minutes
fails the call. So does a 429
for a used-up quota, a spend limit or inactive billing, with the provider's own
message. Some refusals never clear, such as a request larger than your whole
token limit, but look the same to Miso: it keeps waiting until you stop it.
`miso.log` holds the provider's reply.

While a call waits, the line above the Composer, or a running child's row, reads
`rate limited · retrying in 12s` or `provider overloaded · retrying in 4s`. On
main, Esc stops it and leaves a draft alone. Ctrl+C stops it too, once there is
nothing to clear: a draft or an open `!` shell command costs it a press of its
own. In a child's view, Esc returns to main and Ctrl+C stops that child the same
way. An Auto Approval review waits too, and its tool row keeps reading
`reviewing…`. `miso acp` shows nothing while it waits.

This covers `openai`, `openrouter` and configured HTTP providers. Claude Code does its
own retrying for `claude-agent`. An error in a reply that has already started is
not retried.

### Configured providers

For a local CLI that speaks ACP, see [Running an external agent](#running-an-external-agent).
The following settings and switching rules apply to HTTP providers.

Any provider that speaks the OpenAI Responses or Chat Completions API can be added as a `[providers.<name>]` table in `miso.toml`. The table name is the profile's name: non-empty, without `/`, and not `openai`, `openrouter`, `openai_oauth` or `openai_api_key`. Select one of its models with `/model`, set `model` to a Model ID, or name the profile with `provider`. `MISO_PROVIDER` pairs with the file's `model`: to switch to a configured profile by environment, set `MISO_MODEL` (for example `MISO_MODEL=cf/<model>`).

| Key | Meaning | Default |
| --- | --- | --- |
| `url` | Base address; Miso requests `{url}/responses` or `{url}/chat/completions`. Absolute `https`, no query, fragment, username or password; a trailing `/` is trimmed. | Required |
| `endpoint` | `responses` or `chat_completions` | Required |
| `credential` | Name of the environment variable holding the token (letters, digits and `_`, not starting with a digit); a value that is not such a name is rejected, never logged; a name not ending in `_KEY`, `_TOKEN` or `_SECRET` stays visible to sandboxed shell calls | Required |
| `credential_header` | Valid header name carrying the raw token instead of `Authorization: Bearer <token>`; `accept` and `content-type` are rejected because Miso sets those headers itself | Bearer |
| `models_dev` | models.dev providers to map to, in order; the first with a model supplies its price and limits; names non-empty | The entry's own name |
| `models` | Extra models beyond the mapping, listed after it; names non-empty | None |
| `headers` | Extra request headers with string values; `{session_id}` becomes the Session's ID. Miso's `Accept`, `Content-Type` and credential header win over a same-named entry. | None |
| `body` | Extra top-level body fields, merged last. Rejected: Miso's own fields (`model`, `messages`, `stream`, `tools`, `stream_options` on Chat Completions; `model`, `input`, `stream`, `store`, `instructions`, `reasoning`, `include`, `tools` on Responses) and on Responses `previous_response_id` and `conversation`. | None |
| `reasoning_field` | Chat Completions only: response field read as reasoning, `reasoning` or `reasoning_content` | Both |
| `token_limit_field` | Chat Completions only: request field that would carry an output-token limit; parsed and stored, no effect until Miso sends one | None |
| `stream_usage` | Chat Completions only: ask for token usage in the stream with `stream_options` and `include_usage` | `true` |

A faulty name, `url`, `endpoint`, `credential`, header, model list, body field or switch fails config load with an error naming its key. The switches `reasoning_field`, `token_limit_field` and `stream_usage` are rejected on a `responses` entry. A profile reads its token from its environment variable: when unset, `/model` leaves the profile out, and a call started with it unset fails naming it. The token never appears in logs. Clients for configured profiles do not follow redirects.

A profile named without a model (`provider = "cf"`) uses a built-in profile's own default model, or a configured profile's first model alphabetically from its mapping then extra models; with an empty list it uses the config's default model. The built-in defaults are `openai/gpt-6.2-sol` and `openrouter/deepseek/deepseek-v4.1-flash-1214`. A models.dev provider or model the cache lacks logs a warning; the model works without price or limits. A new, edited or removed `[providers.<name>]` entry or URL override takes effect on `/reload`: new Sessions and the pickers use it at once, and an idle open Session on an edited profile builds it again before its next call. A Session with a turn running keeps the provider it started with, and takes the change on a `/reload` once it is idle; a removed profile moves an idle Session to the default model. A provider whose entry did not change is kept as it is, so a running `claude-agent` process is not restarted. The daemon reads credentials from its own environment: a variable exported after it started needs `/restart`. Only the client that ran `/reload` updates its pickers; other open clients and `miso acp` pick up the change when they next start.

### Built-in URL overrides

`[openrouter] url` and `[openai] url` replace the base URL used for model calls of that built-in profile; Miso appends the same Endpoint path. One warning is logged for each override when it starts or changes (at startup and on `/reload`), naming the profile and URL, because requests and the credential go there. These clients do not follow redirects. `[openai] url` applies only to the API key credential: with a stored ChatGPT login, building the provider fails with an error naming `[openai] url`. OpenRouter's Decisions calls and its model lookup keep OpenRouter's addresses.

Example entries for Cloudflare AI Gateway, Modal, Fireworks, Together, Groq, DeepInfra, Cerebras, Nebius Token Factory, Baseten, OpenCode Go and OpenCode Zen are in [docs/providers.md](providers.md).

`/model` lists one `provider/model` row per model for HTTP providers with a
credential. Miso also lists ACP profiles and `claude-agent`. Each CLI checks
its own login when you use it. The active model comes first, then your recent
`/model` picks, newest first, then the rest alphabetically. Miso shares the last
20 picks across runs through `recent-models.json` in the state directory
(`$XDG_STATE_HOME/miso`, or `~/.local/state/miso`).

A pick saves as the Saved Default when a config is loaded and the key is
unlocked. Otherwise it applies to the current run only. In native Sessions
the Status Bar shows the model's name without its provider.

Changing the model within the current provider works at any time. Changing provider only works while the assistant is idle (otherwise: "finish or stop the current turn first"). If the new provider's credential cannot be resolved the switch fails and nothing changes. A Session opened without a credential for its provider leaves it the same way: pick a model of another provider (or, after logging in, of the same one) with `/model`. Running child agents keep the provider they launched with. Reasoning from one provider is not replayed to another; switching back restores the earlier provider's reasoning.

Reasoning effort has no picker: set `reasoning_effort` or `MISO_REASONING_EFFORT`. It is not sent on Chat Completions.

### Claude plans

`claude-agent` uses your Claude plan by running your own `claude` (Claude Code 2.1.340 or newer)
for the model calls. Miso keeps its own tools, approvals, Modes and Sessions; Claude Code's tools,
hooks, skills and saved sessions are off. Its models are the `anthropic` models of the
[models.dev](https://models.dev) cache, such as `claude-agent/claude-opus-5-5`, listed by `/model`
once the cache is read. Claude Code's own aliases (`claude-agent/opus`, `sonnet`, `haiku` and
`fable`) still work as a `model`: Claude Code resolves them, so they show no context window or cost.

```toml
model = "claude-agent/claude-opus-5-5"
# claude_code_prompt = false   # leave out Claude Code's own prompt (default: true)
```

- **Login.** Claude Code keeps it: Miso never reads or stores it. Sign in with `claude auth login`
  and out with `claude auth logout`.
- **API keys.** An exported `ANTHROPIC_API_KEY` takes priority over your plan, and those calls are
  billed per token. Unset it to use the plan.
- **Flagged messages.** When Claude's safeguards flag a message, Miso shows Claude Code's error
  and does not let it answer with another model. Rephrase the message or pick another model.
- **Cost.** For a models.dev model the Status Bar shows an API-equivalent estimate from its prices, not what your plan charges; an alias shows none.
- **Prompt.** By default Claude gets Claude Code's prompt with Miso's after it. With
  `claude_code_prompt = false` it gets only Miso's, but Claude Code still adds one line saying what
  Claude is, a description of the environment and, on a plan, your account's email address. Only
  `miso.toml` sets it, not `/config`, and it applies when the Agent daemon next starts (`/exit`,
  then start Miso again).
- **Managed settings.** Claude Code settings enforced by an administrator still apply.
- **Long waits.** By its documentation, Claude Code gives up on a tool call after about 28 hours,
  approval time included. Miso then continues in a new process.
- **History.** `claude` keeps running between messages and closes after 5 idle minutes. After that,
  and after a cancel, a restart, or a change of Mode, model or provider, Miso resends the
  conversation as text. That uses more of your plan on long Sessions.

## Running an external agent

Choose an [ACP profile](providers.md#external-agents-over-acp) to run a coding
CLI as Main. The CLI manages its own login, context and tools.
Miso sends each new prompt and shows the text, reasoning and tool
activity the CLI reports. Use plain text for your prompts. Commands such as
`!git status` and `/plan` are unavailable in an ACP conversation. To connect an
editor to Miso, use [`miso acp`](#using-miso-from-an-editor-acp).

### Choosing a CLI and model

Define the executable in your own [`miso.toml`](#misotoml). Set `type = "acp"`,
`command` to an executable name or path and optional `args` to a list of literal
strings. Miso starts it directly in the workspace with the Session's environment.
Use a trusted executable and keep credentials out of the arguments. If the
CLI reports an authentication error, sign in through that CLI and try again.

After editing the file, run `/reload` in a native Session or restart Miso.
Choose a profile with `/model`. The picker lists it even if the command is
missing or you still need to sign in.

For example, `codex/default` leaves the initial model to the CLI. The active
profile also lists models the CLI offers. A named model must appear in that
list and the CLI must confirm the selection. Use `/config` to save a default
or `MISO_MODEL=codex/default miso` for one run. ACP profiles cannot serve as
the [Decision Model](#environment-variables).

Switching between a native provider and an ACP profile, or between two ACP
profiles, opens a new Session for you. Other Clients stay in the old one.
If the switch fails, you stay there too. Changing models within the same
ACP profile keeps the conversation.

### CLI permissions

The Status Bar identifies the profile that runs tools. Check its access to files,
commands and the network before you send work. Miso's shell sandbox, approval
rules and Modes cover actions Miso runs. The CLI enforces its own policy.
Review its sandbox settings even in a folder you marked untrusted in Miso.

When you see **CLI controls execution**, choose one of the CLI's numbered
options or press Esc to withdraw the request. A persistent choice applies
in that CLI. Miso forwards the first valid answer to the requesting Session.
`miso -p` cancels external permission requests, including in Yolo Mode.

Press Esc while the CLI works to request cancellation. If it fails to respond,
Miso closes the process. Reopen the Session to continue and check for partial
changes before retrying.

### Delegating over ACP

To use an external agent under a native Main, save this example as
`~/.config/miso/agents/researcher.md` beside your other [agent definitions](#custom-agents).
It uses the `codex` profile from the [examples](providers.md#external-agents-over-acp).

```markdown
---
description: Investigate a technical question
model: codex/default
---
Report the evidence for your answer and identify any uncertainty.
```

In Code Mode, ask Main to delegate a question to `@researcher`. An agent
definition can select a configured profile. Only your user config can supply
the command. Review project definitions before use, since they can select
your CLI. Miso refuses an ACP child in a restricted Mode or with a `tools`
list. Send plain text to the child. Miso sends `@file` as text and rejects
shell commands and explicit Skill requests addressed to that child.

An ACP Main can delegate when the Status Bar shows `delegation available`.
The CLI must accept the MCP server Miso offers and list its tools. Miso gives
the Main CLI a single-use key. Only use a CLI you trust to keep that key private
and pass it only to Miso's relay through the relay's environment.

The server exposes only `subagent` for that Main. Miso revokes access when
the CLI exits or the Session closes. Subagents receive no relay.
Miso applies its usual delegation rules to each call.

Main receives the child ID and can keep working. You can [watch the child](#watching-children),
message it or stop it. A busy ACP child reads follow-ups between prompts.
Results reach Main in Session order. A completed assignment wakes an idle
Main or waits for the current prompt to finish. If you stop Main, pending
results wait for your next message.

### Reopening an ACP Session

With `--continue` or `--resume`, Miso asks the recorded profile to reopen
the same conversation. It tries `session/resume` when advertised, or
`session/load` if the CLI offers only loading. Keep the profile name bound to
the same agent. If you removed it, restore it and reopen the Session.
If the ID expired or the CLI lacks recovery support, you can still read
the transcript and start a fresh Session with `/model` on another profile.

After a crash or an unconfirmed stop, check what the CLI already did before
you send another prompt. Miso marks uncertain work as interrupted and never
automatically resends it. You can still inspect the child's result if delivery
to Main was interrupted.

## Shell permission rules

A shell command skips approval when every command in it (split on `|`, `&&`, `||`,
`;`) matches a rule. Rules come from three places:

- **Defaults:** `ls`, `pwd`, `cat`, `head`, `tail`, `wc`, `grep`, `which`, `echo`,
  `git status`, `git branch`.
- **`miso.toml`:** `[permissions] shell = [...]`.
- **Session rules** added with **Always allow** or `/permissions`.

A rule is whitespace-separated words with an optional trailing `*` for any further
arguments (`cargo test *`). **Always allow** adds the exact command
you were shown, never a wildcard; add patterns in `miso.toml` or `/permissions`.
`read_roots` lists extra directories the agent may read but never write (absolute
or `~/...`). Rules or roots that no longer parse or exist are skipped with a
warning in the log.

A command that cannot be fully read, or that names a path outside the workspace,
always prompts (with [Yolo Mode](#yolo-mode) on it is refused instead; otherwise, with Auto Approval on, the call goes to the Decision Model). Git can run hooks from a repository's own config, which the write
and edit tools can change; `git status` is still a Default (see ADR-0005). This is
a convenience filter, not a sandbox (the [sandbox](#the-shell-sandbox) is separate, and
limits what an allowed command can do). Details:
[ADR-0004](adr/0004-shell-permission-rules.md) and
[ADR-0005](adr/0005-workspace-boundary-guard.md).

## Yolo Mode

Yolo Mode stops shell and MCP calls from prompting so a long run is not left waiting. Turn it on
with `miso --yolo` (also with `--continue` or `--resume`) or `/yolo`; `/yolo` again turns it
off. While it is on the mode line shows `yolo`.

With Yolo Mode on, a shell call runs or is refused, and prompts only in one case (below):

- **Runs:** commands Miso can fully read that stay inside the workspace, whether or not a
  rule matches (`cargo test`, `rm build/old.txt`). They run like any approved call.
- **Refused:** commands Miso cannot fully read (`echo $(date)`, subshells, heredocs) and
  commands with a path argument outside the workspace (`cat /etc/hosts`). Read-only roots
  count as inside only for file-reading commands. The model gets a `yolo_refused` failure: for
  an unreadable command it is asked to rewrite it as plain commands, and for an
  outside-workspace one it is told to work within the workspace and to tell you if the task
  needs more.
- **Temp files:** while the [sandbox](#the-shell-sandbox) is active, a command may also use paths
  below `/tmp` and redirect to a file there or in the workspace
  (`make lint > /tmp/lint.log 2>&1; tail /tmp/lint.log`). This includes changing or deleting other
  programs' files in `/tmp`. The path must be plain: no quotes, variables or globs. `>>`,
  `/tmp` itself, and calls that ask to run `unsandboxed` are still refused.
- **Normal rules:** a command run by a path outside the workspace (`/usr/bin/git status`,
  `../x/run`) goes through the shell permission rules as with Yolo Mode off: it runs if a rule
  matches every segment, otherwise it prompts.

With Auto Approval (`/auto`) on, Yolo Mode decides first. A refused
call never reaches the Decision Model; only a call yolo leaves waiting (a program path outside
the workspace that no rule matches) is reviewed.

The workspace guard is lexical, not a sandbox. It does not see flag values (`--out=/x`,
`-C/x`, `of=/x`), code inside interpreter arguments (`sh -c '…'`), a bare `cd` (which moves to
`$HOME`) or symlinks, and those run unprompted under Yolo Mode. For real isolation, run Miso in
a container or VM.

MCP calls are not shell calls: with Yolo Mode on they run without a prompt and are never refused.

Delegated agents follow the root Session's setting, so toggling it applies to their next
shell or MCP call. Only you can change it; no tool or agent can. It is saved with the Session, and
`--continue` or `--resume` restores it. `/clear` starts a new Session with Yolo Mode off; a
[clean-context build](#review-a-plan) keeps the setting of the Session that planned it.
The `question` tool still pauses a run until you answer. A Session log that records Yolo Mode
cannot be read by a Miso build that predates it. See [ADR-0017](adr/0017-yolo-mode.md).

## MCP servers

An [MCP](https://modelcontextprotocol.io) server gives the model more tools, such as a
documentation search or an issue tracker. Miso supports servers you define in `miso.toml`,
over stdio (a program Miso starts) or Streamable HTTP. It also supports the servers a repository
defines in an `.mcp.json`, once you approve them (see [Servers from `.mcp.json`](#servers-from-mcpjson)).

### Setup

An HTTP server needs a `url`, and usually a header with a credential:

```toml
[mcp.servers.docs]
url = "https://mcp.example.com/mcp"
headers = { Authorization = "Bearer ${DOCS_TOKEN}" }
```

A stdio server needs a `command`:

```toml
[mcp.servers.github]
command = "github-mcp-server"
args = ["stdio"]
env = { GITHUB_TOKEN = "${GITHUB_TOKEN}" }
tools = ["get_issue", "search_code"]
```

Set the variables in the environment you start Miso from (`export DOCS_TOKEN=...`) and keep
credentials out of `miso.toml`. Miso shows a `command`, its `args` and a `url` as written, in the
[MCP tab](#the-mcp-tab) and in the `.mcp.json` prompt, so keep secrets in `env` or `headers`, or in a
`${VAR}`. Their values are never shown. The server name is 1 to 32 letters, digits, `_` or `-`, and it
may not contain `__`.

| Key | Meaning | Default |
| --- | --- | --- |
| `command` | The program of a stdio server, looked up on your `PATH` | required for stdio |
| `args` | Its arguments, a list of strings | none |
| `env` | Extra environment variables for it, a table of strings | none |
| `url` | The `http` or `https` URL of an HTTP server | required for HTTP |
| `headers` | Headers sent with every request, a table of strings | none |
| `tools` | The tools to offer, by the server's own names | every tool |
| `startup_timeout_ms` | How long the handshake and the tool list may take | `10000` |
| `tool_timeout_ms` | How long one call may take | `300000` |
| `enabled` | `false` keeps the server off. The [MCP tab](#the-mcp-tab) still lists it | `true` |

Set `command` or `url`, not both. `args` and `env` belong to stdio servers, `headers` to HTTP ones;
a key that does not fit the kind makes the server fail. The two timeouts are whole numbers of
milliseconds above zero. `enabled` must be `true` or `false`, and an `.mcp.json` entry cannot set it.
Turn a server off with the MCP tab, or write `enabled = false` by hand and run `/reload`.

A stdio server runs in the Workspace Root, in its own process group, with a minimal environment:
`HOME`, `LOGNAME`, `PATH`, `SHELL`, `USER`, `LANG`, `LC_ALL`, `TERM`, `TMPDIR` and `TZ` from your
environment, plus its `env`. Other variables, such as credentials, are not passed on. Its stderr goes
to `miso.log`. An HTTP server is reached without following redirects, so a header never reaches
another host.

### Servers from `.mcp.json`

A repository can define servers in an `.mcp.json` in the Workspace Root. They are programs and URLs
that the repo chose, so Miso starts none until you approve the file.

```json
{
  "mcpServers": {
    "docs": { "type": "http", "url": "https://example.com/mcp", "headers": {} },
    "local": { "command": "node", "args": ["server.js"], "env": {} }
  }
}
```

Each entry is read like a `[mcp.servers.<name>]` table of `miso.toml`, with the same keys and
`${VAR}` expansion:

- `type` is `stdio`, `http` or absent. When it is absent, `command` means stdio and `url` means
  HTTP. `sse` is not supported, and a `type` that does not fit the entry fails that server.
- `enabled`, `tools`, `startup_timeout_ms` and `tool_timeout_ms` are keys of `miso.toml` only. An entry that
  sets one fails. A repo server always uses the default timeouts and offers every tool.
- If `miso.toml` defines a server of the same name, the `miso.toml` one is used and the repo's is
  reported and skipped.
- A repo file cannot allow anything. MCP rules come from `miso.toml` and the Session only, and a rule
  matches by server name, so a repo server named `github` gets your `github/*` rule.
- A bad entry fails that server only. An empty file means no servers. A symlink, a file over 1 MiB
  or one that cannot be read is reported and ignored.

**The prompt.** When a root has an `.mcp.json` that you have not answered, Miso shows the Project
Servers Prompt after the trust prompt, if that applies. It lists the command and arguments that each
server `runs`, or the URL it `connects to`, the names of the `env` or `headers` entries it sets and
the `${VAR}` names it reads. It never shows the values of `env` and `headers`, and they can change what
runs (`PATH`, for example), so open the file to see them. Read the prompt before you approve: the
servers run as you, outside the sandbox, and an approved file can read any variable of your
environment. No server starts while the question is open. A file with no entry that parses does not ask.

A short word of plain ASCII is shown as it is. Any other word, such as a long one or one with a space
or a quote mark, is shown in quotes, with characters you could not see as escapes (`\u{1b}`). In a URL
every character outside ASCII is an escape, because a host can look like another one.

Choose `Start servers` or `Don't start`. Either answer is saved in `miso.toml` with the SHA-256 of
the file you were shown:

```toml
[projects."/Users/me/code/repo"]
mcp_json = { decision = "approved", sha256 = "<hash of .mcp.json>" }
```

An approval starts the servers in the same Session, at once or when the running turn ends. You do
not need `/clear` or `/restart`. The prompt stays open, showing `Saving…`, until the answer is saved,
and if the save fails it says so and Enter sends the answer again. A decline starts nothing, and
stops the servers of this file that already run, between turns. Every open Session on the same root
follows the saved answer.

**A changed file asks again.** The answer belongs to the exact bytes you saw. If the file changes, by
you, by `git pull` or by the model, nothing starts and Miso asks again, whatever you answered before.
A Session reads the file when it starts, and again when your answer or the trust of the folder
changes. If it then differs from what you approved, the servers of the old version stop, between
turns.

**Esc** closes the prompt and saves nothing, so the next Session asks again.

**To change an answer,** use the `.mcp.json` row of the [MCP tab](#the-mcp-tab): `Start servers` for
an unanswered or declined file, `Don't start` for an approved one. You do not need to edit
`miso.toml`.

Miso does not ask, and starts no Project Server, for a root you marked untrusted (`/trust`), for HOME
and for a parent of HOME. Marking a folder untrusted stops its repo servers, between turns. Yolo Mode and `/auto` do not answer the question. Trusting a folder for the
shell sandbox does not approve its `.mcp.json`. The two are separate answers.

### Variables

`${VAR}` in `command`, `args`, `env`, `url` and `headers` (names and values) is replaced from the
environment of the Miso you launched, or of your login shell for a Session
[continued with no terminal](#after-a-restart-or-crash). `${VAR:-default}` uses `default` when the variable is unset
or empty. A variable that is unset, with no default, fails that server and the message names the
variable. A `${` inside a default, as in `${A:-${B}}`, is refused, and so is a `${` with no closing
`}` or a name that is not letters, digits and `_`. A literal `${` cannot be written; put such a
command in a script file.

### Tools

A server's tools reach the model as `mcp__<server>__<tool>`. A character other than a letter, digit,
`_` or `-` becomes `_`, names are cut at 64 characters, and a name that is too long or clashes with
another gets a short hash at the end. Servers are taken in name order, so a name does not depend on
which server answered first. Rules and approvals use the server's own tool name.

`tools` limits the server to the tools it names. A name the server does not have is reported. A tool
named `*` is never offered. Subagents get the same MCP tools, and the `tools` list of an agent
definition can narrow them by their `mcp__<server>__<tool>` names.

In Plan Mode only a tool its server marks read-only is offered. That mark is the server's own
claim: it never lets a call skip approval.

### Approval

Every MCP call needs your approval, unless one of these applies:

- **An MCP rule** allows it. `[permissions] mcp` takes rules written `server/tool` for one tool
  or `server/*` for every tool of a server:

  ```toml
  [permissions]
  mcp = ["docs/*", "github/get_issue"]
  ```

  A rule splits at the first `/`, so a tool name may contain one. A rule that does not parse is skipped
  with a warning in the log. `*` is only allowed alone, as `server/*`. Rules only reduce prompts.
  There are no deny rules.
- **Always allow** at the [prompt](#approval-prompts) adds `server/tool` for the rest of the
  Session, subagents included, and releases calls already waiting for that tool. It never adds a
  wildcard; write `server/*` in `miso.toml`. A tool whose name holds a `*` cannot be remembered, so
  it is not offered there.
- **[Yolo Mode](#yolo-mode)** is on: MCP calls run without a prompt.

`/permissions` lists the Config and Session MCP rules apart from the shell rules, and removes
Session ones. The MCP tab does not edit rules. A server you reconnect or enable keeps the rules,
Yolo Mode and `/auto` as they were. With `/auto` on, the Decision Model reviews a waiting
call before you see it. It is shown the server, the tool, the full arguments, the rules in force, your
request and the recent conversation, but not the tool's description, which the server wrote. Calls
that a rule allows are never reviewed.

The shell sandbox does not apply. Calls to a server are approved the same way in every
[sandbox mode](#the-shell-sandbox).

### Results

A result's text blocks are joined. Structured data is used only when there is no text. Images, audio
and binary resources become a short note and their bytes are dropped. A result the tool marks as an
error fails the call. Text is cut at 100 KiB. Cancelling a call, or the tool timeout, tells the server
to stop.

### When a server fails

A server that has a bad definition, does not start, or does not answer in time never stops the Session.
Miso starts without its tools and shows one row above the Composer, such as
`MCP github: did not finish starting in time`. While servers connect the row reads
`Connecting to MCP servers…`. When a Session starts, a prompt you send meanwhile waits and runs
afterwards. When a server starts later or is reconnected, a prompt does not wait for it and runs
without its tools. At most five rows show,
the last saying how many more there were. A rejected tool, such as one whose schema Providers would
refuse, is a row too. Reasons may name a server, variable, key or `tools` entry you wrote, but
never quote a configured value, so a header or a variable's value does not reach the screen or the
log. What a server itself prints on stderr is logged as it is, so a server that prints its arguments
or headers puts them in the log.

If a server dies later, its calls fail with `mcp_unavailable`, which tells the model that you can
reconnect the server in `/mcp`. An HTTP request that got no readable answer fails with the same
code; the next call may work. Miso never reconnects a server by itself.

### The MCP tab

`/mcp` (default key `<leader>i`), or the last tab of `/config`, lists the servers of this Session.
Each row shows the name, where the server is defined (`miso.toml` or `.mcp.json`) and how it stands:
`connecting`, `connected, 3 tools`, `failed: <reason>` or `disabled`. A repo's `.mcp.json` has one row
of its own, with its answer (`unanswered`, `approved` or `declined`) and how many servers it lists.
There is no such row for a root Miso does not ask about (see above). With nothing to list the tab
says `No MCP servers`. It opens while servers connect and during a turn.

Enter on a row opens its details, and Esc goes back to the list. A server's details show its command
or URL as written, the variables it reads, the names of its `env` or `headers` entries, its error
and the tools the model is offered, by the server's own names. Values of `env` and `headers` are
never shown. The details end with what you can do:

- **Reconnect** closes the server and starts it again with the config the Session holds, then lists
  its tools again. It changes this Session only. A server that fails again shows the new reason.
- **Disable** and **Enable** are for a server of `miso.toml`. Disable writes `enabled = false` into
  its entry and stops it, and Enable changes that to `true` and starts it. The change is saved, so a
  disabled server is off in every open Session of this Daemon and does not start with a new one. If
  the save fails the tab shows `Not saved: …` and the server does not change. A server of
  `.mcp.json` has neither: answer the file instead.
- **Start servers** and **Don't start** are in the details of the `.mcp.json` row, as described
  [above](#servers-from-mcpjson). For a file you have not answered, the details show the same
  question as the startup prompt. The tab offers `Don't start` only for an approved file, and the
  startup prompt is where you decline a file you have not answered.

A change waits for the running turn to end, so the tools of a turn do not change and no call of the
root is cut off. The row reads `change pending` meanwhile. A Subagent that is running loses a server
you reconnect or disable: a call it has in flight ends and its later calls fail with
`mcp_unavailable`. Enter is ignored for a moment after the options change, so a key on its way does
not choose for you. A Subagent's view shows the tab, with nothing to do.

Changing the tool list can invalidate the Provider's prompt cache, so the next call may be slower and
cost more.

### When changes apply

The Daemon reads `miso.toml` when it starts, so a new or edited server definition and a change to
`[permissions] mcp` apply after `/restart`. `enabled`, the trust of a folder and your `.mcp.json`
answers apply to open Sessions as soon as they are saved, or on `/reload` when you edited the file by
hand, each between turns. A prompt you send right after a change waits until the change is saved, so a
server you turned off is not offered to it. A message you send to a Subagent does not wait: it can
still be offered that server's tools, and its calls to them fail with `mcp_unavailable` once the server
has stopped.

`/reload` keeps the servers running with their tools and rules. It follows `enabled`, trust and the
answers, as above. A server you deleted from `miso.toml`, or whose entry you broke, stays as it was
until `/restart`: a disabled server stays off and one that runs keeps running.

An `.mcp.json` is read each time a root starts. Servers belong to one root Session: they start with
it, and `/clear` ends them and starts them again. A slow server therefore delays the first answer of every Session by up
to its startup timeout. A first run of `npx` that downloads a package can take longer than 10
seconds and be reported as failed: raise `startup_timeout_ms`.

Closing a server ends its input, then sends SIGTERM to its process group after 3 seconds and kills
the group after at most 4, or about 6 when a send was stuck. Nothing waits for it, so `/clear` is
not delayed. A root closed while its servers are still connecting starts closing them once
connecting finishes, at most the longest startup timeout later. A server that ignores the end of its
input can stay alive until it is killed, and a force-killed Daemon (`kill -9`) can leave servers
running.

### Limits

- No OAuth (a 401 fails the server: set `headers`), no legacy SSE transport, and no MCP resources,
  prompts, sampling or elicitation. A server's tool list is read when it connects and refreshed only
  by a reconnect. A dead server is reconnected only when you ask, in the MCP tab.
- A server's tools are read in at most 64 pages, and at most 512 of them are offered after `tools`
  applies; the rest are one reported problem, so name the ones you need in `tools`. A description
  is cut at 2 KiB.
- Some Providers refuse a whole request over one tool schema they cannot take. Miso fills in a missing
  object `type`, `properties` and array `items`, and removes `anyOf`, `oneOf`, `allOf`, `enum`, `not`
  and `$ref` from the root (the server still checks them). A tool is not offered, and a row says
  so, when its schema is not for an object, is only a choice or a reference at its root, or is larger
  than 64 KiB.
- A server can list a small schema whose nested references take very long to check. The check runs
  on the Session's loop before approval, so Cancel cannot stop it. `/restart` does, but the turn
  then continues and the model may call the tool again: remove the server from `miso.toml` or
  `.mcp.json` first. Configure only servers you trust.
- Approving an `.mcp.json` does not cover what it runs: if it starts `node ./server.js`, the model
  can still edit `server.js`. The answer belongs to one folder, so each clone or linked worktree
  asks again. The model can write an `.mcp.json` and so cause the question.
- **MCP servers run outside the sandbox, with your full authority.** A stdio server is a program you
  chose to run, and an approved call can do what the server can do. MCP rules, `/auto` and Yolo Mode only
  reduce prompts; none is a security boundary.

A Session log that records MCP rules cannot be read by a Miso build that predates them. See
[ADR-0022](adr/0022-mcp-servers.md).

## Themes

`default`, `catppuccin`, `dracula`, `gruvbox`, and `solarized`. Set `theme` in
`miso.toml` or `MISO_THEME`, use `/theme` to preview one for the current run
(not saved), or `/config` to save one.
