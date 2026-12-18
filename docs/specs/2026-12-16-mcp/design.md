# MCP Client Support

## Problem

- Miso cannot use MCP servers. ADR-0007 names them as one of the four extension routes, and the Plan and Code prompts already mention MCP search tools, but nothing is built.
- This affects users who rely on documentation, search or issue-tracker servers, and repos that ship an `.mcp.json`.
- Today they work around it with shell commands or skills that call each service's CLI or API.

## Scope

**In scope:**

- MCP tools from stdio servers and Streamable HTTP servers with static headers.
- Server definitions in the user's `miso.toml` and in a repo's `.mcp.json`.
- Approval of MCP calls: prompt, "always allow", config allow rules, Auto Approval and Yolo Mode.
- Approval of a repo's `.mcp.json` before its servers start.
- An optional list of the tools to offer from a `miso.toml` server.

**Out of scope:**

- OAuth and the legacy SSE transport.
- MCP resources, prompts, sampling and elicitation.
- `tools/list_changed` and reconnecting a dead server.
- An `/mcp` panel, editing servers in `/config`, and a command to undo a declined `.mcp.json`.
- Sandboxing MCP servers, approving each repo server separately, and sharing connections between Sessions.

## User Stories

### US-1: Use a configured server (must)

As a Miso user, I want to add an MCP server to `miso.toml`, so that the model can use its tools in every project.

- Given a stdio or HTTP server in `miso.toml`, when a Session starts, then its tools are offered to the model as `mcp__<server>__<tool>`.
- Given an approved call, when the server answers, then the model receives the result and it is stored like any other tool result.
- Given Plan Mode, then only tools the server marks read-only are offered, and their calls still need approval.
- Given a server with a `tools` list, then only the listed tools are offered, and a listed name the server does not have is reported.

### US-2: Use a repo's servers (must)

As a Miso user, I want a repo's `.mcp.json` to work, so that a team can share its servers.

- Given an `.mcp.json` with no saved answer, then Miso lists its commands, URLs and variable names and asks whether to start its servers. None starts before the user approves.
- Given an approved file, when a Session starts, then its servers start without asking again.
- Given a file that changed since the answer, whether approved or declined, then Miso asks again and starts none of its servers until then.
- Given a root the user marked untrusted, or HOME or a parent of it, then its servers never start and Miso does not ask.
- Given Yolo Mode or Auto Approval, then neither answers this question.
- Given the model creates or changes `.mcp.json`, then the usual write, edit and Shell Call rules apply, and none of its servers start until the user approves the new version.

### US-3: Control calls (must)

As a Miso user, I want to approve MCP calls, so that the model cannot cause external effects unseen.

- Given a call no rule allows, then the Permission Prompt shows the server, the tool and the arguments.
- Given "Run and always allow", then later calls to that one tool run without a prompt for the rest of the Session, Subagents included, and calls already waiting for the same tool are released.
- Given Yolo Mode, then MCP calls run without a prompt.

### US-4: See failures (must)

As a Miso user, I want a broken server named, so that I can fix it without losing the Session.

- Given a server that has a bad definition, fails to start or times out, then Miso reports its name and the reason, and the Session starts without it.

### US-5: Auto Approval (should)

As a Miso user, I want `/auto` to cover MCP calls, so that long runs need fewer prompts.

- Given Auto Approval is on, when an MCP call waits, then the Decision Model approves, denies or escalates it as it does a Shell Call.

### US-6: Manage rules (should)

As a Miso user, I want to allow tools in advance and see what is allowed.

- Given `[permissions] mcp` rules, then matching calls run without a prompt in every Session.
- Given `/permissions`, then Config and Session MCP rules are listed, and Session ones can be removed.

## Constraints

- The UI never imports Providers, and nothing below the UI imports it (ADR-0008).
- External input is parsed once at the boundary, and impossible states are not representable (ADR-0003).
- Files stay under 1000 lines. `src/agent/agent_loop.rs` is at 990 and `src/config.rs` at 942.
- The Protocol is a tolerant reader (ADR-0015), so its changes must be additive.

## Context

A root Session starts in `Host::start_root`. `Root::spawn` builds the Tool Registry and starts the Agent loop, which keeps that registry for its whole life. Subagents get a filtered copy of it through `ToolRegistry::for_child`.

A tool asks the execution gate for permission with a `GateRequest`. Its `ApprovalRequest` already carries a generic title and details, and the prompt can draw a call that is not a Shell Call. Remembering rules, rechecking waiting calls and the Auto Approval review understand only shell commands.

| Concern | Existing solution | Decision | Current requirement |
|---|---|---|---|
| Runtime-defined tools | `ToolRegistry`, `trait Tool` (`src/tool/`) | reuse | US-1 |
| Gate, scheduling, cancellation | `ToolContext`, `Scheduler` | reuse | US-1, US-3 |
| Generic tool rendering | `ToolKind::Other` (`src/agent/types/tool_item.rs`) | reuse | US-1 |
| Sharing with Subagents | `ToolRegistry::for_child` | reuse | US-3 |
| Registry assembly | `Root::spawn` (`src/daemon/host.rs`) | modify | US-1: connect before the loop starts |
| Server definitions | none | new | US-1, US-2 |
| MCP connections | none; `rmcp` is the official SDK | new | US-1 |
| Directory Trust | `TrustStanding` (`src/config/trust.rs`) | reuse | US-2: an untrusted or untrustable root blocks repo servers; its meaning does not change |
| Approving a repo's servers | none; the Trust Prompt is the pattern | new | US-2 |
| Saved answers per root | `[projects."<root>"]` in `miso.toml` (`src/config/{settings,edit}.rs`) | modify | US-2 |
| Approval facts | `ApprovalRequest.shell` (`src/tool/context.rs`) | modify | US-3 |
| Session Rules | `ShellRules`, `SessionPermissions` (`src/agent/shell_permissions.rs`) | modify | US-3, US-6 |
| MCP rule matching | none; shell rules match words | new | US-3, US-6 |
| Decision Model review | `ReviewRequest`, `REVIEW_RUBRIC` (`src/agent/auto_approval.rs`) | modify | US-5 |

### References

| Project | Revision | What was taken |
|---|---|---|
| Codex | `af74524125` | The default call timeout (300 s), a minimal child environment, `mcp__server__tool` names with a hash on clashes |
| OpenCode | `5d90f633af` | Parallel connections, a status per server, failures that do not stop the Session |

## Architecture

```text
miso.toml --+
            +--> McpServer list --> connect (parallel) --> McpTool adapters --> ToolRegistry --> Agent loop
.mcp.json --+  (approved file)      src/mcp/               one per tool         (then immutable)
```

### New modules

| Module | Job | Tested through |
|---|---|---|
| `src/config/mcp.rs` | Parse both formats into `McpServer`; pure | Text in, servers and problems out |
| `src/mcp.rs`, `src/mcp/` | Connect, list tools, call and shut down; the only code that imports `rmcp` | An `sh` script that answers JSON-RPC, and an HTTP mock |
| `src/agent/tools/mcp.rs` | `impl Tool` for one MCP tool: name, schema, gate, result mapping | A `ToolContext` channel with a fake caller |
| `src/agent/mcp_permissions.rs` | `McpRule`, the rule set and matching; pure | Rule and call in, verdict out |

Untrusted input is parsed in two places: server definitions in `src/config/mcp.rs`, and server responses in `src/mcp/`.

### Existing modules that grow

| Module | Gains |
|---|---|
| `src/daemon/host.rs` | Keeps the `miso.toml` servers and adds those of an approved `.mcp.json`. `Root::spawn` connects before `agent_task_with_subagents` and owns the connections until the loop ends |
| `src/agent/shell_permissions.rs` | `SessionPermissions` carries MCP rules; `evaluate_mcp` applies Yolo Mode, then the rules |
| `src/tool/context.rs` | `ApprovalRequest.shell: Option<..>` becomes one enum: shell, MCP or other |
| `src/agent/agent_loop/prompt_decisions.rs` | `recheck` and Remember handle the MCP variant; the child-to-root channel carries either kind of rule |
| `src/agent/agent_loop/rule_changes.rs` | Removing an MCP rule |
| `src/agent/auto_approval.rs` | The review request and rubric cover an MCP call |
| `src/agent/types/` | A root-only Session field for MCP rules, and the live server state |
| `src/config/{trust,settings,edit}.rs` | The saved Project Server Decision of a root |
| `src/main.rs` | The Daemon's exit signals every live server's process group; `rmcp`'s own logging is off |
| `src/protocol/` | Live MCP state in the Snapshot, and what the UI shows before asking about an `.mcp.json` |
| `src/ui/realm/components/` | The Permission Prompt body, MCP rows in `/permissions`, and a new prompt for `.mcp.json` |

`agent_loop.rs` gains one dispatch arm. If that takes it over the limit, existing dispatch code moves out first.

### Starting servers

1. `Host::start_root` takes the servers from `miso.toml`. It adds those from `.mcp.json` if the file is approved and the root is not blocked (see Approving a repo's servers).
2. `Root::spawn` publishes each server as connecting, then connects to all of them in parallel. Each has its own startup timeout, which covers the handshake and listing tools.
3. It registers the tools in definition order, so names do not depend on which server answers first, and publishes each server as connected or failed.
4. It starts the Agent loop.

Commands sent before step 4 queue and are handled when the loop starts. This includes `Shutdown`, so closing a root can also take up to the longest startup timeout. The UI shows "Connecting to MCP servers…" until then.

Connections belong to one root Session, because the environment and Workspace Root differ per Session. Subagents share them. They are closed when the root's loop ends, so `/clear` starts the servers again.

The live state holds a status per server and a list of problems, each a text label and a reason. The list covers what belongs to no server: a bad entry, a file that cannot be read, a name clash. The state is part of the Snapshot, because Clients attach after servers start connecting, and it survives a new Session in the same loop.

### Connections

- Use `rmcp` 3.15 with `default-features = false` and its client, child-process and reqwest Streamable HTTP features. It uses reqwest 0.13, as Miso does. It needs `process-wrap` 11, so Miso moves from 10 to 11.
- A stdio server runs in the Workspace Root and its own process group. `rmcp` does not kill the group on a normal close, so Miso does it afterwards.
- The Daemon's exit (`/restart`, SIGTERM) runs no destructors, so it also signals the group of every live server. It does not wait for them (ADR-0015).
- Its environment is `HOME`, `LOGNAME`, `PATH`, `SHELL`, `USER`, `LANG`, `LC_ALL`, `TERM`, `TMPDIR` and `TZ` from the Client Environment, plus the definition's `env`. Other credentials are not passed on.
- Its stderr goes to `miso.log`, tagged with the server name.
- HTTP does not follow redirects, so custom headers cannot reach another host.
- A 401 fails the server with "needs credentials; set `headers` (OAuth is not supported)".
- Failure reasons come from a fixed set (for example: did not start, timed out, needs credentials, HTTP status). Library error text is never shown or logged, because it contains URLs and config values. `rmcp`'s own logging is off for the same reason.
- If a server dies later, its calls fail with `mcp_unavailable`, and the message tells the user to start a new Session.

### The tool adapter

- **Names:** characters outside `[A-Za-z0-9_-]` become `_`, and names are capped at 64 characters. A name that is too long or clashes gets a short hash suffix. The adapter keeps the original name for the call and for rules.
- **Filter:** a `tools` list in `miso.toml` keeps only the tools it names.
- **Registration:** tools register one at a time. An invalid schema drops that tool with a warning and keeps the rest of the server. A tool named `*` is dropped too, because remembering it would allow the whole server.
- **Eligibility:** `AllModes` when the server sets `readOnlyHint`, otherwise `NonPlanModes`. The hint never affects approval.
- **Execution:** the registry validates arguments, the adapter asks the gate, and only then does it call the server. Cancelling or timing out sends MCP's cancel notification.
- **Results:** text blocks are joined. Structured data is used only when there is no text. Images and other binary content become a short placeholder. `isError` becomes a tool failure. Text is cut at 100 KiB before it is stored.

### Approval

1. With Yolo Mode on, the call is permitted.
2. If a Config or Session MCP rule matches, it is permitted.
3. Otherwise it waits for approval and offers exactly `server/tool`, never a wildcard.
4. With Auto Approval on, the Decision Model reviews a waiting call first.

The Decision Model sees the server, the tool, the full arguments, the rules, the user request and the recent conversation. It does not see the server's tool description or hints, because the server writes them and they could carry instructions.

Only the root stores Session MCP rules. A Subagent reads them live and passes a remembered rule to the root, as it does for shell rules.

### Approving a repo's servers

Directory Trust keeps its meaning: whether the Sandbox may write in a folder. Starting a repo's programs with the user's full authority is a separate decision, the **Project Server Decision**.

| Root | `.mcp.json` | Result |
|---|---|---|
| Marked untrusted, or HOME or a parent of it | any | Servers never start; Miso does not ask |
| Any other | No saved answer, or the file changed since | Miso asks; no server starts |
| Any other | Approved, unchanged | Servers start |
| Any other | Declined, unchanged | Servers do not start; Miso does not ask |

- The prompt lists each command with its arguments or each URL, the names of the `env` or `headers` entries it sets, and the names of the variables the file uses. It shows the file's own text as written, with nothing expanded, and no variable value. Every entry that parses is listed, including one whose name `miso.toml` uses, so an approval never covers a server the prompt did not show. When the file defines no server that could start, Miso does not ask.
- Problems of the file are reported when the answer is ask or approved. A file that cannot be read (a symlink, too large, unreadable) is reported unless the root is blocked. A declined or blocked root reports nothing about it.
- The answer is saved with the SHA-256 of the file the user was shown. The Daemon reads the file once, checks the hash and parses those same bytes. Esc saves nothing, so Miso asks again in the next Session.
- If the Trust Prompt also applies, it comes first. Answering "don't trust" means the second question is not asked, also in a Session with turns, where the answer applies from the next Session.
- If the Session has no turns yet, approving starts a fresh one, as the Trust Prompt does. While servers are still connecting, the prompt says that the answer is saved and a new Session will follow.
- To undo a decline, the user removes the entry from `miso.toml` and runs `/restart`, because the Daemon keeps the config it read at start.

### Changes to `.mcp.json`

`.mcp.json` is an ordinary workspace file. The saved answer holds the file's hash, so a file that the model created or changed starts nothing until the user has seen its servers and approved them. The loader accepts only a regular file: a symlink is reported and ignored. An empty file means no servers.

## API Design

### `miso.toml`

```toml
[mcp.servers.context7]
url = "https://mcp.context7.com/mcp"
headers = { CONTEXT7_API_KEY = "${CONTEXT7_API_KEY}" }

[mcp.servers.github]
command = "github-mcp-server"
args = ["stdio"]
env = { GITHUB_TOKEN = "${GITHUB_TOKEN}" }
tools = ["get_issue", "search_code"]   # default: every tool
startup_timeout_ms = 10000   # default
tool_timeout_ms = 300000     # default

[permissions]
mcp = ["context7/*", "github/get_issue"]
```

### `.mcp.json`

```json
{
  "mcpServers": {
    "docs": { "type": "http", "url": "https://example.com/mcp", "headers": {} },
    "local": { "command": "node", "args": ["server.js"], "env": {} }
  }
}
```

`type` is `stdio`, `http` or absent. When it is absent, `command` means stdio and `url` means HTTP. `sse` is reported as unsupported. An entry that sets `tools` or a timeout fails, because those keys exist only in `miso.toml`; repo servers always use the default timeouts and offer every tool.

### Saved answer for a repo

```toml
[projects."/Users/me/code/repo"]
trust = "trusted"
mcp_json = { decision = "approved", sha256 = "<hash of .mcp.json>" }
```

`decision` is `approved` or `declined`. Only the Daemon writes it. An entry that does not parse counts as no answer.

### Rules for both formats

- Each entry parses into `McpServer { name: ServerName, transport: Stdio { .. } | Http { .. }, timeouts }`. A bad entry is a problem for that server only.
- `ServerName` is 1 to 32 characters of `[A-Za-z0-9_-]`, without `__`.
- `${VAR}` and `${VAR:-default}` expand from the Client Environment in `command`, `args`, `env`, `url` and `headers`. A missing variable fails that server and is named in the problem.
- If both files define a name, the `miso.toml` server is used and the repo one is skipped with a notice.
- A repo file cannot grant permissions. Allow rules exist only in `miso.toml` and the Session.
- Changes to `miso.toml` servers and rules apply after `/restart`. `.mcp.json` is read each time a root starts.

### Protocol

All changes are additive:

- `Action::RemoveSessionMcpRule`.
- Config MCP rules in `PermissionsOverview`.
- A live state per server: connecting, connected, or failed with a reason.
- The problems that belong to no server.
- What the UI needs to ask about an `.mcp.json`: its hash and, as written in the file, the commands, URLs and variable names to show. It is sent only when the question applies.
- A setting that saves the answer with the hash the user was shown.

The comment on `MIN_SUPPORTED` lists the additions that an older peer cannot read, so the release that ships them raises it.

Server definitions can hold secrets. The approval summary carries a URL or argument as the file wrote it, unexpanded, so the user can read it. They stay in the Daemon and never enter `SavedDefaults`, which is sent to Clients. Failure reasons must not include header or environment values.

### Tool failure codes

| Code | Meaning |
|---|---|
| `mcp_tool_error` | The tool answered with `isError` |
| `mcp_timeout` | No answer within the tool timeout |
| `mcp_unavailable` | The connection is gone |

## Data Model

- The root Session gains a set of MCP rules, logged as a new `SessionField`. Existing logs load unchanged. An older build cannot read a log that contains the field, as with Yolo Mode (ADR-0017).
- The approval enum keeps the existing `shell` key in its stored form and adds `mcp`. Neither key means "other"; both is a parse error.
- Live server state is not stored in the Session Log.
- No migration is needed.

## Documentation

- ADR-0019 records MCP support and amends ADR-0004, 0016, 0017 and 0018.
- New glossary terms: **MCP Server**, **MCP Tool**, **MCP Rule**, **Project Server** (a server defined by a repo's `.mcp.json`) and **Project Server Decision** (the user's saved answer on whether a root's Project Servers may start, for one exact version of the file). **Directory Trust** is not changed.
- `README.md` and `docs/usage.md` describe setup and the limits below.

## Delivery

Two PRs, in this order:

1. Servers from `miso.toml`: approval rules, Auto Approval, connections, the tool adapter and the UI. Useful on its own.
2. Servers from `.mcp.json`: the saved decision, loading and the prompt.

ADR-0019 lands with the first and is extended by the second.

## Trade-offs

### Alternatives considered

- **Start the loop at once and add tools as servers connect:** rejected. The registry would become live state in the loop, and each late server would invalidate the Provider's prompt cache.
- **Two fixed tools, `mcp_search` and `mcp_call`:** rejected. The model needs extra steps and sees no schemas, and approval has to look inside the call.
- **A hand-written MCP client:** rejected. `rmcp` is the official SDK and fits Miso's existing dependencies.
- **Trust read-only hints for approval:** rejected. The hint is only the server's own claim.
- **Make `.mcp.json` a Protected Path:** rejected. The saved answer already stops a changed file from starting anything, and the model could not help the user edit the file.
- **Let Directory Trust start repo servers:** rejected. Folders already trusted for Sandbox writes would start running programs after the upgrade, and a git pull could add one without a prompt.
- **Approve each repo server separately:** rejected for now. Approving the whole file covers the same changes with one question.
- **Share connections between Sessions:** rejected for now. It would make `/clear` faster, but needs a pool with its own lifetime rules and would share a stateful server's state.

### Known limitations

- MCP servers run with the user's full authority, outside the Sandbox.
- Approving `.mcp.json` does not cover what it runs. If it starts `node ./server.js`, the model can still edit `server.js`.
- The answer belongs to one folder, so each clone or linked worktree asks again.
- An approved `.mcp.json` can read any variable in the Client Environment through `${VAR}`.
- Rules match by server name, so a repo server named `github` gets the user's `github/*` rule.
- The model can write an `.mcp.json` and so cause the question. The user must read what the prompt lists before approving.
- A slow server delays the first answer of every Session, including after `/clear`, by up to its startup timeout.
- A first `npx` run that downloads a package can take longer than 10 seconds and be reported as failed.
- A force-killed Daemon (`kill -9`) can leave servers running.

## Validation

- **Config:** both formats, variable expansion, missing variables, bad entries, name clashes, and symlinked, empty and missing `.mcp.json` files.
- **Repo servers:** no process starts for a file that is undecided, declined or changed since its answer, or in an untrusted or HOME root. Approving starts them, also when the answer is given while other servers are connecting.
- **Connections:** both transports, startup timeout, 401, redirect, server death, and no process left after a close, a startup timeout or a Daemon stop, tested with a server that ignores end of input and starts a helper.
- **Agent loop with a fake server:** prompt, always allow, recheck of waiting calls, a rule remembered by a Subagent, Yolo Mode, each Auto Approval ruling, the Plan Mode tool list, cancel and call timeout.
- **Tool adapter:** name cleaning and clashes, the `tools` list, a tool named `*`, invalid schemas, each result type and the size limit.
- **Compatibility:** existing Session Log and approval fixtures still load.
- **Secrets:** no header or environment value appears in Protocol messages, failure reasons, logs or `Debug` output, including a key in a URL and a mistyped `headers`. The one exception is the approval summary, which shows a URL or argument written in `.mcp.json` as written, so that the user can read what they approve; it is built before any `${VAR}` is expanded and its `Debug` output hides it.
- `make lint` and `make test` pass, followed by a manual run for each PR: Context7 (HTTP) and one `npx` server (stdio) for the first, a repo `.mcp.json` for the second.

## Open Questions

None.
