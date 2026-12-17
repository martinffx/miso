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
