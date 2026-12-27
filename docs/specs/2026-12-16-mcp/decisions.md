# Unattended Decisions

Choices made by the unattended run where the plan, the design and the code disagreed. `design.md` and `plan.json` are unchanged; where an entry differs from them, the entry applies.

## T5, T10: servers are kept in name order, not file order

- **Answer:** The "definition order" of the design and T10 is alphabetical by server name. T10 registers tools in `McpConfig.servers` order and must test that two servers whose cleaned tool names clash get the same names whichever answers first.
- **Why:** `toml` sorts table keys. Its `preserve_order` feature applies to the whole process and changes which bad keybinding is reported (`src/keymap/parse.rs`). Any fixed order meets the design's reason: names must not depend on which server answers first. The cost is that a user cannot choose which of two clashing tools gets the hash suffix.
- **Source:** Loop batch 1

## T3, T10: the Host test for `[permissions] mcp` moves to T10

- **Answer:** T10 gains a required case in `src/daemon/host/mcp_tests.rs`: a `[permissions] mcp` rule lets a started root's call run without a prompt, and the same call with no rule waits for approval. The test must be seen to fail with the `with_config_mcp` call removed.
- **Why:** Nothing can make an MCP call in a started root before T10. A test now could only read a private field, which the testing rules forbid.
- **Source:** Loop batch 1

## T3, T5, T14: the new config keys are documented in T14

- **Answer:** T14 documents `[permissions] mcp` and every `[mcp.servers.<name>]` key in `docs/usage.md`, with `${VAR}`, `${VAR:-default}`, the refusal of a nested `${` in a default, and that changes apply after `/restart`. T14 also updates `.agent/skills/miso-development/references/session-store-and-config.md`, which its file list omits.
- **Why:** The rule asks for a usage line per key, not in the same commit. The plan gives `docs/usage.md` to T14, in the same PR, and the keys do nothing before T10.
- **Source:** Loop batch 1

## T9: a tool's input schema is repaired or the tool is dropped

- **Answer:** A missing root `type`, missing `properties` and a missing `items` on an array are filled in. `anyOf`, `oneOf`, `allOf`, `enum`, `not` and `$ref` at the root are removed when the schema also has properties; the server still checks them. `unevaluatedProperties` goes with them, because it only makes sense beside them. A list-style `items` becomes `{}`. A tool is dropped, with a problem, when its schema is not for an object, is only a choice or a reference at its root, or is larger than 64 KiB.
- **Why:** OpenAI-style Providers refuse the whole request over one such schema, so one ordinary tool would break every turn. The registry validates against the same repaired schema that is sent.
- **Source:** Loop batch 2

## T6, T7: the connection's transport owns the process group, with a 4 s limit on closing

- **Answer:** Closing a connection ends the server's input, then sends SIGTERM after 3 s, then kills the whole group after at most 4 s. Nothing waits for it, so `/clear` is not delayed. A transport that is dropped unclosed kills the group at once, and so does the Daemon's exit. A server that ignores end of input can outlive its root by up to 4 s, or about 6 s when a send was stuck.
- **Why:** The first version killed the group before the input closed, so a server that saves its state on exit lost it on every `/clear`. It also held the id of a server that had exited by itself, so a later kill could have hit a reused id.
- **Source:** Loop batch 2

## T6, T9: limits on a server's tool list

- **Answer:** 64 pages (`rmcp`'s default; more fails the server), 512 tools per server after the `tools` filter (the excess is one problem) and 64 KiB per schema. `ToolRegistry::register` is unchanged.
- **Why:** Registration is quadratic and has no await, so thousands of tools would block a root's start. 512 is far above real servers.
- **Source:** Loop batch 2

## T9, T14: a schema that is expensive to check is a known limitation

- **Answer:** Nested `$ref`s are not limited. T14 documents, in ADR-0019 and `docs/usage.md`: a server can list a small schema whose nested references take very long to check. The check runs on the Session's loop before approval, so Cancel cannot stop it; `/restart` does. Configure only servers you trust.
- **Why:** `$defs` and `$ref` are normal output of Pydantic and Zod, and a static count would refuse working tools. The user configured the server, and a stdio server already has the user's full authority.
- **Source:** Loop batch 2

## T7: Ctrl-C on a foreground Daemon also ends the servers

- **Answer:** `miso daemon` handles SIGINT like SIGTERM and exits with code 130.
- **Why:** Servers sit in their own process groups, so they miss the terminal's signal and would be left running.
- **Source:** Loop batch 2

## T11: approval prompts show characters that have no width

- **Answer:** A character that the terminal would not draw at all (bidi overrides and isolates, zero-width space, U+FEFF) is shown as an escape such as `\u{202E}`. This is the code that already escapes what cannot be drawn, so Shell, Question and Trust prompts show it too. Otherwise Shell prompts draw as before.
- **Why:** These characters were silently left out, so the user could approve text with something missing. Invisible characters attached to a visible one (joiners, variation selectors) still do not show; that is a tracker issue.
- **Source:** Follow-up pass

## T3: `*` in an MCP rule is only allowed alone

- **Answer:** `github/get_*` is refused with a warning, like a misplaced `*` in a shell rule. Only `server/*` is a wildcard. A tool whose own name holds a `*` gets no "always allow".
- **Why:** The rule was accepted as a literal name, never matched, and `/permissions` listed it as in force.
- **Source:** Follow-up pass

## T8, T9: an HTTP call with no readable answer does not say that the connection is gone

- **Answer:** The code stays `mcp_unavailable`. The text says that the server gave no usable answer, that the call may still have run, and to start a new Session if the next call fails too.
- **Why:** `rmcp` fails one request and keeps running, so the old text was false for HTTP. A new error mapping is more code than the wording problem needs.
- **Source:** Follow-up pass

## T6, T8: Miso asks for the newest protocol version that has an `initialize` handshake

- **Answer:** The client announces `LATEST_WITH_INITIALIZE`, not `rmcp`'s default version.
- **Why:** The default version has no `initialize`. A server that echoes it makes `rmcp` drop the session id, and an HTTP server with sessions then refuses every later request.
- **Source:** Follow-up pass

## T4: the deny rule for MCP calls in the review rubric

- **Answer:** Deny covers MCP calls that create, change or delete data, or send secrets or workspace contents to a service, "without the user asking for it". No live model was checked.
- **Why:** The old text also matched an overwrite the user asked for, and a deny settles the call without asking. One side effect is for the user to judge: sending secrets was denied before whatever the request said. In a Subagent, the request the reviewer sees is written by the root's model.
- **Source:** Follow-up pass

## An MCP call that sends a secret is never approved automatically

- **Answer:** Auto Approval escalates an MCP call that sends a secret when the request seems to ask for it, and denies it otherwise. Workspace contents keep the rule from T4.
- **Why:** In a Subagent the request the reviewer sees is written by the root's model, which text it read may have misled. Always denying would also refuse a call the user meant. This is an instruction to the Decision Model, not a check in code.
- **Source:** The user (miso-dm9m)

## Follow-up items left as they are

- **The gap between a server's start and its process group (stdio):** leave; only the comment names it. It needs the Daemon to exit in that moment and a server that ignores end of input. Holding the lock would make the exit wait for a blocked start.
- **`RuleSet` in `shell_permissions.rs`:** leave; moving it is part of the existing file-split issue (miso-d041.17).
- **The counter in tool-name hashes:** leave; it makes a clash impossible, and the shorter version would only report one.
- **One review rubric for Shell and MCP calls:** leave; plan T4 asks for it, and the shell clauses are unchanged.
- **Reserved header names are refused at connect, not at config load:** leave; a header name may hold `${VAR}`, and `rmcp` does not publish its list.
- **`agent_loop.rs` at 993 lines:** leave; it is under the limit and tracked in miso-d041.17.
- **Source:** Follow-up pass

# PR 2: servers from `.mcp.json`

## T16: errors share the Directory Trust setting key

- **Answer:** `Setting::ProjectServers` reports `SettingKey::ProjectTrust`.
- **Why:** Both write the root's `[projects]` entry, and only one of the two prompts is open at a time.
- **Source:** T16

## T17: what the summary shows of `env` and `headers`

- **Answer:** The names of the `env` and `headers` entries a server sets, next to the `${VAR}` names it reads. Never a literal value.
- **Why:** The design lists commands, URLs and variable names. An entry such as `NODE_OPTIONS` can change what a command runs, so its name must be visible, and a literal value can be a secret.
- **Source:** T17 brief

## T17: which problems are reported

- **Answer:** Parse problems in `.mcp.json` are reported when the standing is ask or approved. A file that cannot be read is reported unless the root is blocked. A declined root reports no parse problems.
- **Why:** There the user has already said no, so a row about the file would only be noise. An unreadable file has no hash, so only the root's trust can say whether to report it.
- **Source:** T17 brief

## T17: no protection code of its own

- **Answer:** Loading `.mcp.json` reuses Miso's existing file reader or a plain regular-file check. It adds no size, FIFO or other handling.
- **Why:** The user asked for the standard protections instead of special ones for this file. The saved answer with the file's hash is what stops a changed file from starting anything.
- **Source:** The user, during T17

## T15: `.mcp.json` is not a Protected Path

- **Answer:** T15 was built and then reverted. The design and plan no longer have it.
- **Why:** The saved answer belongs to the file's exact contents, so a changed file starts nothing until the user approves it. Protecting the file as well added code for little gain.
- **Source:** The user

## T18: a second Client can answer after "Don't trust"

- **Answer:** Left as it is. "Don't trust" closes the question in the Client that answered. Another Client attached to the same root can still approve; the answer is saved, starts nothing in an untrusted root, and its banner wrongly says the servers start next Session.
- **Why:** Nothing can start, the case needs two Clients on one root, and the user prefers simple code to guards for rare cases. Fixing it means checking the standing again in the prompt.
- **Source:** PR 2 review round 2
