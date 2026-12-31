# ADR-0001: Approved Unsandboxed Shell Execution

## Status

Accepted. Amended by [ADR-0017](0017-yolo-mode.md): with Yolo Mode on, shell calls run without approval (except a program run by a path outside the workspace, which follows the rules), and the setting is restored on resume.
Also amended by [ADR-0018](0018-os-native-shell-sandbox.md): Shell Calls run in an OS sandbox by default, and only an approved Unsandboxed Request and a User Shell Call (or `off` mode, or an unavailable sandbox) run with the full authority described here. The startup banner now shows the sandbox state, and warns about unsandboxed execution only when no sandbox is active.
Also amended by [ADR-0011](0011-session-as-persistent-shared-state.md) (2026-12-31): a model's shell call waits until its start is saved, and one of a finished response that had not started when Miso stopped passes the Execution Gate again, without a new Provider call, if its turn continues.
A `!` command the user types needs no approval: see [ADR-0001: prioritize user-requested tool work](0001-prioritize-user-requested-tool-work.md).

## Context

Miso needs a model-facing shell tool, but has neither a sandbox nor a general permission system. Executing model-generated commands immediately would silently grant the model all authority of the Miso process.

## Decision

Every shell call requires explicit user approval. Approved commands execute unsandboxed with Miso's normal OS authority and complete inherited environment. Before approval, Miso canonicalizes the command and resolves the interpreter from a non-empty `$SHELL`, or `/bin/sh` when `$SHELL` is absent or empty. The Session's Tool Item carries an immutable approval request containing the canonical command, interpreter, timeout, and Workspace Root, which the UI reads from Session snapshots. The terminal expands literal tabs to spaces for display and labels that behavior; all other canonical command content is shown unchanged. The startup banner warns about unsandboxed execution once per MisoApp run; approval prompts do not repeat it.

Approval is recorded in the live Session before execution, and the Session is saved in the background; the call is released without waiting for that save. A crash before the save lands recovers the call as it was last saved, and recovery never restores execution authority. If the resolved interpreter cannot start, the call fails instead of retrying with a different interpreter. Restoring an in-flight call revokes its prior execution authority and records an interruption; execution requires a new Provider call and approval. (Amended 2026-12-31: a call that had not started when a restart cut it off passes the Execution Gate again, without a new Provider call; its earlier approval does not count.) Tokio and process-wrap manage each call's process group. Completion, timeout, cancellation, and task drop attempt immediate group termination, with bounded reaping and output draining. Cleanup is best effort: detached descendants, OS-denied signals, and abrupt Miso termination can prevent it. Miso does not enumerate or verify descendant processes. Cleanup failures are logged separately without replacing completed output or exit status. Non-UTF-8 execution paths are shown with reversible hexadecimal encoding. Miso is Unix-only.

## Consequences

Miso has a clear user-controlled authority boundary without introducing a sandbox or policy language. Approval adds a durable Agent/UI lifecycle and does not prevent commands from accessing any credential already present in Miso's environment. Canonicalization and one-time interpreter resolution ensure the approved command/interpreter pair is the pair that executes; tab expansion is an accepted display-only difference.
