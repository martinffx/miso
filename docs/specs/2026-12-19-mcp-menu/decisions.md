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
