# Unattended Decisions

Choices made while running the plan without asking. Each is for review in the PR.

## T5: design.md does not say which tool names a server's state lists

- **Answer:** `McpServerState.tools` lists the tools the model is offered, by the server's own names. A tool left out by the `tools` filter, or refused for its schema or name, is not listed.
- **Why:** US-1 wants the list so that the user knows "what the model can use".
- **Source:** Loop batch 2

## T5: a test said that no part of a server's definition is ever published

- **Answer:** The command, arguments and URL are now published as written. The test still checks that `env` and `headers` values are never published, and now also that no failure reason quotes any part of the definition.
- **Why:** US-2 shows the "command or URL as written". ADR-0022 decision 8 covers failure reasons, not the target. A secret written straight into an argument or URL is therefore visible in the tab and in the state sent to Clients.
- **Source:** Loop batch 2

## T7: what happens when the .mcp.json no longer matches the approval it runs under

- **Answer:** When this root's trust or answer changes, the file is read again. If its content no longer matches the approval, the old version's running servers stop too, so what runs is what a new Session would start. A repo server about to be added has no pending row; it appears when it starts.
- **Why:** The plan says a hash that no longer matches starts nothing, but not what becomes of servers that already run. The approval covers one exact version of the file (ADR-0022 decision 11).
- **Source:** Loop batch 2

## mcp_servers.rs: deleting a disabled server's entry from miso.toml started it

- **Answer:** A missing or invalid entry says nothing, so the server stays as it was until `/restart`: a disabled one stays off, an enabled one keeps running. The set of disabled names stays the only record. It is carried over where the config is published, so a new root agrees. Enable always takes the name off the set.
- **Accepted limit:** The set goes by name. If the user adds a disabled `miso.toml` entry with the name of a running `.mcp.json` server and later deletes it again, the repo's server stays off until `/restart`, because the tab offers Enable only for `miso.toml` servers.
- **Why:** US-4 says a disabled server does not start. Stopping an enabled server whose entry is gone was rejected: it goes against "/reload keeps the running MCP servers" in plan.json and against existing tests.
- **Source:** Loop batch 2

## config_owner.rs: /reload could publish an older read over a newer save

- **Answer:** Fixed here. Publishing a `/reload` reads the Saved Defaults again under the owner's lock, so a save made while the reload was preparing is kept.
- **Why:** The race is older than this work, but now it could start servers the user had just declined or disabled, which breaks the first preserved behaviour in plan.json.
- **Source:** Loop batch 2

## T8: the startup prompt closed at once on "Don't start"

- **Answer:** Both answers keep the prompt open, showing "Saving…", until the published summary has the answer. If the save fails, the prompt says so and Enter sends the answer again.
- **Why:** The plan closes the prompt "when the published summary has an answer" and shows a failed save. Closing at once hid a decline that was not saved.
- **Source:** Loop batch 3

## T11: what the tab offers where the design leaves room

- **Answer:** For an unanswered `.mcp.json` the tab offers only "Start servers"; "Don't start" for it stays in the startup prompt. A repo server that is off (see the limit above) has no action. A Disable that waits for the turn to end cannot be undone until it applied. The `.mcp.json` row shows "change pending" while its servers still have to start or stop.
- **Why:** US-5 offers "Start servers" for an unanswered or declined file and "Don't start" for an approved one. US-4 gives an `.mcp.json` server no Disable, and Enable would write to a `miso.toml` entry that does not exist.
- **Source:** Loop batch 4

## T11: an Enter could choose something the user was not looking at

- **Answer:** On the MCP tab, Enter is ignored for 300 ms in the list and for 1 s in every detail view, after the options change what they stand for and after another prompt covered the tab. Both startup prompts, for the Directory Trust and for the `.mcp.json`, wait 1 s too. A held key first repeats after about 500 ms, so a shorter wait lets the repeat of the Enter that opened a view choose in it: holding Enter on a disabled server could end as an Enable, on a running one as a reconnect, and on "Don't start" as an approval. A keyboard set to wait 1 s or more before it repeats can still get through; telling a repeat from a press needs a terminal feature that not all have. A second Enter meant for an approval could otherwise trust the folder or approve its servers when another prompt covered the startup prompt.
- **Why:** An approval must carry the version that was shown, and starting a repo's servers runs its code. The plan asks for the dwell only on the required lines.
- **Source:** Loop batch 4

## T12: every command needs a default key

- **Answer:** `/mcp` gets `<leader>i`, a letter nothing else used. It is listed after `config`, so typing `/m` still picks `/model` first.
- **Why:** The keymap tests require a key for each command. The plan names none.
- **Source:** Loop batch 4

## src/ui/views/mcp_servers.rs: an approval could cover text it did not show

- **Answer:** The startup prompt and the tab show each word of a `.mcp.json` definition whole. A control, bidirectional or invisible character is drawn as an escape such as `\u{1b}`, in quotes. Before, it was removed from the text, while the program or the connection still got it. Such a file is shown, not refused. A name with a decomposed accent is therefore drawn with an escape too.
- **Why:** A `.mcp.json` could hide part of a command, or show one host and connect to another. The startup prompt on `main` has the same hole.
- **Source:** Finish review round 1

## src/ui/realm/components/trust_prompt.rs: the prompt promised that nothing changes before the next Session

- **Answer:** The Directory Trust prompt says that its answer applies to shell commands from the next Session, and that the folder's approved MCP servers start or stop now or when the running turn ends. That line must have been on screen before Enter counts.
- **Why:** T7 made an open root follow trust, so Trust can start programs at once.
- **Source:** Finish review round 1

## src/agent/agent_loop.rs: a prompt sent right after a Disable still got the server's tools

- **Answer:** A new turn waits while a save of its Session runs or a published config has not been taken in. A running turn is never held. Cancel gives a waiting prompt back, and a root whose last Client left stays open until it has run. Any unfinished save holds the prompt, also one of the theme. A reviewer asked for approval of this as new behaviour; it is what US-4 requires, so it was fixed.
- **Why:** Reproduced 10 times out of 10. A declined server's tool could be called.
- **Source:** Finish review round 1

## src/agent/agent_loop/reload.rs: a queued `/reload` could undo a newer answer

- **Answer:** A root that handles `/reload` takes the owner's newest config, not the copy that came with the command.
- **Why:** In a Session that was still connecting, it started servers the user had just declined.
- **Source:** Finish review round 1

## src/config/edit.rs: Disable wrote a broken entry for a server that was deleted from `miso.toml`

- **Answer:** The file is left alone and the server stops. It is off until `/restart`, when it is gone.
- **Why:** An entry with only `enabled = false` is an MCP Problem and takes the name from a repo's server.
- **Source:** Finish review round 1

## src/agent/agent_loop.rs: a prompt queued behind a denied call still got the disabled server's tools

- **Answer:** Server changes apply before any new turn starts, also while the scheduler still holds a denied call or another prompt's file read. The earlier fix only made a new turn wait for the save; this is another cause of the same symptom.
- **Why:** Reproduced: the next turn was offered the disabled server, and a call to it ran.
- **Source:** Finish review round 2

## Follow-up pass: what was fixed

- **How an approval draws text.** One rule for command words, names, paths and problem labels: a word of plain ASCII up to 64 characters without a quote mark is shown bare, anything else in quotes. In a URL, and in a word that holds `://`, every character outside ASCII is an escape, because a host can look like another one. A server line that takes several rows is indented from the second row on. An accented path is therefore in quotes.
- **Program or connection.** Each server's line says `runs` or `connects to`. Without that, a program that a repo holds at a path written like a URL was drawn exactly like a server on the web.
- **Hidden values.** The prompt says that the values of `env` and `headers` are not shown and can change what runs.
- **Trust prompt.** It says "Any approved MCP servers in a .mcp.json here start or stop now, or when the running turn ends". After a save it says only "Saved.". In HOME without a sandbox it no longer says that shell calls run read-only. "Don't trust" no longer closes the `.mcp.json` question before the save is published.
- **Typing.** A letter typed while a prompt still waits starts the wait again, so the Enter that ends a message does not answer it. This holds for every prompt that waits.
- **After an `@file` prompt** the Session was never idle again, so a change in the tab waited for the next prompt. The check that caused it is gone.
- **Two queued `/reload`s** no longer leave a false error about an unknown Mode.
- **Tool names** that a server sends are published cut to 64 characters. The calls use the full name.
- **`mcp_unavailable`** also says that a running Subagent does not get the server back.
- Tests for the reconnect of a server that died and for a Cancel with a pending reconnect, and corrections of false sentences in the docs and comments.

## Follow-up pass: what was left, and why

- `V` on a long command within the wait makes the user scroll to its end: it errs on the safe side.
- No feedback in the tab while a Session's first servers connect, and the list keeps its cursor by row: no wrong action follows.
- `/reload` reads `miso.toml` on an async thread: a small local file, rarely.
- Trust in a Session with no turns starts the servers twice, with a short overlap, as any `/clear` does.
- An old save error can show again after a lost connection: comparing by value would hide a second, equal failure.
- The disabled names are passed beside `RootServers`, the registry is a parameter of six functions, `offered` and `reconnect` sit beside `Link`, the private struct `Server`, the public `config::mcp` module, `McpServerChange` with one variant, the second footer, and one test that calls private helpers: refactors or taste, with no wrong behaviour shown.
- `keeping_off` and the resize check stay: earlier reviews asked for them.
- The process-order tests stay: reconnect, disable and decline reach the process slot by different paths.
- A long run of spaces inside a word can be drawn shorter at a row break, and a host without `://` in an argument is not escaped: all other text is shown, in quotes.
- A fixed 200 ms wait in one test: it asserts that something does not happen, and cannot fail falsely.

## Follow-up pass: filed for the owner to decide

- `miso-6pnn`: a `.mcp.json` server can set `PATH` and so choose the program its command runs.
- `miso-f72v`: the tab shows a server that died as connected.
- `miso-vhhb`: `/reload` is lost for a Session that is switching provider (older than this work).

## Decided by the owner, 2026-12-20

- **Enable** changes `enabled = false` to `true` and no longer removes the key, so every comment stays (`miso-x9po`). This replaces US-4's "the key is removed".
- **`PATH` and other values in a `.mcp.json`** (`miso-6pnn`): left as it is. The prompt shows the names, warns that the values are hidden, and blocks none.
- **A server that dies** (`miso-f72v`): restarted up to 3 times, in a separate PR.
