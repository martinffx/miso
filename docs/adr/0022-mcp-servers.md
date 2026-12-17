# ADR-0022: MCP Servers From `miso.toml`

## Status

Accepted. Amends [ADR-0004](0004-shell-permission-rules.md) (MCP calls have rules of their own, with the same purpose), [ADR-0007](0007-minimal-terminal-only-scope.md) (MCP is now built, as the fourth extension route), [ADR-0016](0016-auto-approval-by-a-decision-model.md) (the Decision Model also reviews MCP calls), [ADR-0017](0017-yolo-mode.md) (Yolo Mode permits MCP calls) and [ADR-0018](0018-os-native-shell-sandbox.md) (MCP servers and their calls are outside the Sandbox). Builds on [ADR-0003](0003-type-driven-simplification-and-file-size.md), [ADR-0008](0008-event-driven-layered-architecture.md), [ADR-0011](0011-session-as-persistent-shared-state.md) and [ADR-0015](0015-agent-daemon-and-client-protocol.md).

## Context

ADR-0007 names MCP servers as one of four ways to extend Miso, and the Code and Plan prompts mention MCP search tools, but nothing was built. Users who rely on documentation, search or issue-tracker servers had to wrap each service's CLI in a skill or a shell command.

This ADR covers servers defined in the user's `miso.toml`. Servers defined by a repository (`.mcp.json`) are not supported yet. They need their own decision about who may start a repo's programs, and that decision is not made here.

## Decision

1. **Two transports, static credentials.** A server is a child process speaking MCP over stdio, or a Streamable HTTP endpoint with static `headers`. Miso uses `rmcp`, the official SDK, and no other code imports it (`src/mcp/`). Not supported: OAuth (a 401 fails the server with "needs credentials; set `headers`"), the legacy SSE transport, MCP resources, prompts, sampling and elicitation, `tools/list_changed`, and reconnecting a dead server.

2. **Definitions are parsed once, at the config boundary.** `[mcp.servers.<name>]` becomes an `McpServer` (`src/config/mcp.rs`). The name is 1 to 32 characters of `[A-Za-z0-9_-]` without `__`. `${VAR}` and `${VAR:-default}` expand in `command`, `args`, `env`, `url` and `headers` from the Client Environment of each Session, never the Daemon's. A bad entry, a missing variable or a nested `${` inside a default fails that server only and is reported as an MCP Problem; the config still loads. Servers are kept in name order, because TOML tables have no order, so tool names never depend on which server answered first.

3. **One set of connections per root Session.** `Root::spawn` connects every server in parallel, each within its own startup timeout (default 10 s, covering the handshake and the tool list), registers the tools, and only then starts the Agent loop. Commands sent meanwhile queue. The Tool Registry stays immutable for the life of the loop, so the Provider's prompt cache is not invalidated by a late server. The connections end when the loop ends: `/clear` starts the servers again, and Subagents share the root's connections through a weak handle.

4. **A stdio server runs in the Workspace Root, in its own process group, with a minimal environment.** It gets `HOME`, `LOGNAME`, `PATH`, `SHELL`, `USER`, `LANG`, `LC_ALL`, `TERM`, `TMPDIR` and `TZ` from the Client Environment, plus the definition's `env`. Its stderr goes to `miso.log`, tagged with the server name. An HTTP server is reached without following redirects, so a header cannot reach another host.

5. **Tools are `mcp__<server>__<tool>`.** Characters outside `[A-Za-z0-9_-]` become `_`, names are capped at 64 characters, and a name that is too long or clashes gets a short hash suffix. The adapter keeps the server's own name for the call, the approval and the rules. A `tools` list in the definition keeps only the tools it names; a name the server lacks is reported. A tool named `*` is dropped, because remembering it would allow the whole server.

6. **Every call is gated, and the user's choices decide.** The order is: Yolo Mode permits; then a Config (`[permissions] mcp`) or Session MCP Rule that matches permits; otherwise the call waits for approval. "Run and always allow" offers exactly `server/tool`, never a wildcard. The Sandbox Mode does not change this. With Auto Approval on, the Decision Model reviews a waiting call first and sees the server, tool, full arguments, the rules, the user request and the recent conversation, but never the tool's description or hints, because the server writes them and they could carry instructions. A server's `readOnlyHint` makes its tool eligible in Plan Mode and nothing else; it never affects approval.

7. **Rules are a parsed type.** An MCP Rule is `server/tool` or `server/*`, split at the first slash. Rules are the union of Config and Session sources, with no deny and no precedence, as in ADR-0004. Session MCP Rules live on the root Session next to the shell rules; Subagents read them live and pass a remembered rule to the root. `/permissions` lists both sources and removes Session rules (`Action::RemoveSessionMcpRule`).

8. **Failures name the server and never quote what the user wrote.** A failure reason comes from a fixed set (did not start, timed out, needs credentials, HTTP status, and so on). Library error text is never shown or logged, because it can quote URLs, headers and environment values, and `rmcp`'s own log events are dropped. A server that fails does not stop the Session. The live state (connecting, connected, or failed with a reason, plus the MCP Problems) is a Live Change, part of the Snapshot, and never logged. The UI shows `Connecting to MCP servers…` and then one row for each failure.

9. **A tool call has a result contract.** The registry validates arguments, the adapter asks the gate, and only then calls the server. Cancelling or timing out (default 300 s) sends MCP's cancel notification. Text blocks are joined; structured data is used only when there is no text; images and other binary content become a short placeholder; `isError` becomes a tool failure (`mcp_tool_error`, with `mcp_timeout` and `mcp_unavailable` for the other two). Text is cut at 100 KiB before it is stored.

10. **Servers in `miso.toml` apply from the next Daemon start.** The Daemon reads the config once, so a change to `[mcp.servers]` or `[permissions] mcp` needs `/restart`.

## Considered Options

- **Start the loop at once and add tools as servers connect:** rejected. The registry would become live state in the loop, and each late server would invalidate the Provider's prompt cache.
- **Two fixed tools, `mcp_search` and `mcp_call`:** rejected. The model needs extra steps and sees no schemas, and approval would have to look inside the call.
- **A hand-written MCP client:** rejected. `rmcp` is the official SDK and fits Miso's dependencies (reqwest, tokio).
- **Trust read-only hints for approval:** rejected. The hint is only the server's own claim.
- **Share connections between Sessions:** rejected for now. It would make `/clear` faster, but needs a pool with its own lifetime rules and would share a stateful server's state.
- **Sandbox the servers:** out of scope. A server often needs the network, credentials and its own files, which the Sandbox is built to deny.

## Consequences

- **Servers run outside the Sandbox, with the user's full authority.** A stdio server is a program the user chose to run, and an approved MCP call can do whatever the server can. The Sandbox (ADR-0018) covers Shell Calls only, as it does not cover the `read`, `write` and `edit` tools. MCP Rules, Auto Approval and Yolo Mode only reduce prompts; none is a security boundary. Configure only servers you trust.
- **Downgrade cost.** The root Session's MCP Rules are logged as a new `SessionField`. A Session Log that holds one cannot be read by a binary that predates it (`LogError::Corrupt`). Logs without the field load unchanged, and no format bump is made. This is accepted, as for Yolo Mode (ADR-0017). `MIN_SUPPORTED` must be raised by the release that ships MCP (see the comment on it) for the other additive Protocol changes: an MCP subject on an approval, `LiveChange::Mcp`, `Snapshot::mcp`, `Action::RemoveSessionMcpRule` and the Config MCP Rules in `PermissionsOverview`.
- **Closing has a grace period.** Closing a connection ends the server's input, sends SIGTERM to its process group after 3 s, and kills the whole group after at most 4 s. Nothing waits for it, so `/clear` is not delayed. A transport dropped unclosed kills the group at once, and so does the Daemon's exit (`/restart`, SIGTERM, and SIGINT on a foreground `miso daemon`, which exits with code 130). A server that ignores end of input can outlive its root by up to 4 s, or about 6 s when a send was stuck. A force-killed Daemon (`kill -9`) can leave servers running.
- **Tool schemas are repaired or the tool is dropped.** OpenAI-style Providers refuse a whole request over one schema they cannot take, so one ordinary tool would break every turn. A missing root `type`, missing `properties` and a missing `items` on an array are filled in. `anyOf`, `oneOf`, `allOf`, `enum`, `not` and `$ref` at the root are removed when the schema also has properties (the server still checks them), and `unevaluatedProperties` goes with them. A list-style `items` becomes `{}`. A tool is dropped, with a problem, when its schema is not for an object, is only a choice or a reference at its root, or is larger than 64 KiB. The registry validates arguments against the same repaired schema that the model is sent.
- **Tool caps.** Listing stops failing the server after 64 pages. At most 512 tools per server are offered after the `tools` filter; the rest are one problem, which names `tools` as the way to choose. Descriptions are cut at 2 KiB. Registration is quadratic and has no await, so thousands of tools would block a root's start.
- **A schema can be expensive to check.** Nested `$ref`s are not limited, because `$defs` and `$ref` are normal output of Pydantic and Zod and a static count would refuse working tools. A server can list a small schema whose nested references take very long to check. The check runs on the Session's loop before approval, so Cancel cannot stop it; `/restart` does. Configure only servers you trust.
- **Startup delays the first answer.** A slow server delays the first answer of every Session, `/clear` included, by up to its startup timeout. A first `npx` run that downloads a package can take longer than 10 s and be reported as failed; raise `startup_timeout_ms`.
- **Order is by name.** A user cannot choose which of two clashing tool names gets the hash suffix.
- **A dead server stays dead.** Its calls fail with `mcp_unavailable`, and the message tells the user to start a new Session.
- **Repo-defined servers are not supported yet.** A later decision will cover a repository's `.mcp.json`, including who may start a repo's programs and how the file is protected.
