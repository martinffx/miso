# ADR-0023: Permissions Decide, The Sandbox Contains

## Status

Accepted. Amends [ADR-0018](0018-os-native-shell-sandbox.md) (a sandboxed call is gated like any other; an Unsandboxed Request is no longer user-only; the `prompt` Sandbox Mode is gone), [ADR-0004](0004-shell-permission-rules.md) and [ADR-0005](0005-workspace-boundary-guard.md) (Permission Rules and the Workspace Guard apply to every Shell Call the model makes) and [ADR-0016](0016-auto-approval-by-a-decision-model.md) (the Decision Model also reviews Unsandboxed Requests).
Amended by [ADR-0017](0017-yolo-mode.md), decision 8: one exception to "it never allows a call". Under Yolo Mode an active Sandbox lets a call use `/tmp` and redirect to files, which is refused without one.

## Context

ADR-0018 let the Sandbox answer a permission question. In the default `on` mode a sandboxed call ran without being checked at all, and a call that needed the network, a git write or a credential could be approved only by the user, one call at a time, at a prompt that read "Run unsandboxed". Permission Rules, "always allow" and Auto Approval did nothing in that mode. Every commit, fetch and push stopped on the user, and everything else ran without asking.

Users want to control whether a command runs. How it is contained is a background detail.

## Decision

- **Permissions decide.** Every Shell Call the model makes goes through the same gate, whatever the Sandbox Mode: Yolo Mode, the Workspace Guard and Permission Rules, then the Decision Model while Auto Approval is on, then the user.
- **The Sandbox contains.** It decides only how an allowed call runs. It never allows a call and never adds a prompt.
- **An Unsandboxed Request is an ordinary gated call.** Config and Session Permission Rules clear it, the Decision Model reviews it knowing what it asks for, and the user may allow it always. The built-in Default Permissions do not clear it: `git status` can run a hook from the repository's own config, which is harmless inside the Sandbox and is not outside it.
- **The Permission Prompt does not mention the Sandbox.** It offers "Allow once", "Always allow" and "Deny". An Unsandboxed Request adds its reason and one line, `Needs: full access to your machine`.
- **Sandbox Mode is `on` or `off`.** `on` now does what `prompt` did, so a saved `prompt` is read as `on`.

## Considered Options

- **Keep sandboxed calls ungated, and gate only Unsandboxed Requests.** Rejected. It means fewer prompts, but the user cannot say whether a contained command runs.
- **Keep Unsandboxed Requests user-only.** Rejected. ADR-0018 gave no reason for it, and it made Auto Approval useless for git and network work.

## Consequences

- There are more checks than before. A build or a test with no matching rule goes to the Decision Model, or to the user while Auto Approval is off.
- A rule or the Decision Model can now approve a call that runs with full authority, the network and credentials. The Sandbox no longer guarantees that the user is asked first.
- A Permission Rule does not record what a call needed: one remembered for a sandboxed call also clears the same command as an Unsandboxed Request.
- An Unsandboxed Request still leaves the Sandbox entirely, even when it needs only the network. Opening only what a call needs is follow-up work.
- With Yolo Mode on, an Unsandboxed Request that Yolo Mode does not refuse runs without a prompt.
