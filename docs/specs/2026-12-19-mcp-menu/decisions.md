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
