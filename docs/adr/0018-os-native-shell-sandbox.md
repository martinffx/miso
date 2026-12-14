# ADR-0018: An OS-Native Sandbox for Shell Calls

## Status

Accepted. Amends [ADR-0001](0001-approved-unsandboxed-shell-execution.md) (Shell Calls are sandboxed by default; an approved call no longer always runs with Miso's full authority), [ADR-0004](0004-shell-permission-rules.md) (Permission Rules apply only to gated calls and never approve an Unsandboxed Request) and [ADR-0005](0005-workspace-boundary-guard.md) (the Workspace Guard is skipped for sandboxed calls in `on` mode). Builds on [ADR-0003](0003-type-driven-simplification-and-file-size.md), [ADR-0008](0008-event-driven-layered-architecture.md) and [ADR-0016](0016-auto-approval-by-a-decision-model.md).

## Context

Under ADR-0001 an approved Shell Call runs with Miso's full OS authority and environment. ADR-0004 and ADR-0005 cut the number of prompts but are not a boundary, and ADR-0004 left a real sandbox as a later decision. Users want fewer prompts without giving the model full authority, and protection from mistakes after approval.

## Decision

- **Sandbox Mode.** `[sandbox] mode = "on" | "prompt" | "off"` in `miso.toml` (default `on`; an unknown value warns and uses `on`; saved in `/config`, applies on restart).
  - `on`: a Shell Call runs sandboxed with no gate. The Workspace Guard and Permission Rules do not apply and Auto Approval does not review it.
  - `prompt`: gating is unchanged (rules, guard, Auto Approval), and the approved call runs sandboxed.
  - `off`: ADR-0001 behaviour exactly.
- **Backends.** macOS runs `sandbox-exec` with a Seatbelt profile that denies by default and allows only what builds need (reads, process exec, one mach lookup for user names). Linux runs `bwrap` with a read-only root, the write roots bound, secrets masked, and new net, pid and session namespaces. The policy is built once per root Session from the Client's HOME, TMPDIR and XDG_RUNTIME_DIR, and the profile or argv is a pure function of it.
- **Writes** are allowed only in the Workspace Root, `/tmp` (`/private/tmp` on macOS), the Client's `TMPDIR`, the git common dir (a linked worktree keeps its git data outside the Workspace Root), `~/.cache` (and `~/Library/Caches` on macOS), `~/.cargo/registry`, `~/.cargo/git` and the four cargo lock files under `~/.cargo`.
- **Network.** External network is blocked and loopback is allowed. Blocking loopback breaks local test servers, and the backends would differ. Unix sockets are allowed under `/tmp` and `TMPDIR`, since the daemon tests bind there.
- **Secrets.** `~/.ssh ~/.aws ~/.gnupg ~/.netrc ~/.config/gh ~/.kube ~/.docker` and Miso's auth file can be neither read nor written, and the user runtime directory is hidden on Linux (a tmpfs over `$XDG_RUNTIME_DIR`: D-Bus and the Miso daemon socket). On macOS, launchd lookups are denied, so only `lsd` and `launchservicesd` are unreachable, and `open` and `launchctl submit` fail. The sandboxed env drops `*_KEY`, `*_TOKEN`, `*_SECRET`, `*PASSWORD*`, `AWS_*` and `SSH_AUTH_SOCK`.
- **Unsandboxed Request.** The shell tool advertises an optional `unsandboxed` string (a Justification: one line, at most 500 characters) only while a sandbox is active. A call that sets it always stops on a Permission Prompt that shows "Run unsandboxed" and the reason, with no always-allow. It is user-only: no Permission Rule (Default, Config or Session) clears it, the Decision Model never reviews it, and its empty offer means the Daemon refuses a Remember (`RulesRefused`). If approved it runs with ADR-0001 authority and the full env. The Justification is stored on the Tool Item. When no sandbox is active, a supplied `unsandboxed` is a tool input error.
- **Yolo Mode.** [ADR-0017](0017-yolo-mode.md) still applies in every Sandbox Mode: a model call Yolo Mode refuses (unreadable, or outside the workspace) is refused before it is planned, sandboxed or not. It never prompts and never runs.
- **Unavailable fallback.** If `bwrap` or `sandbox-exec` is missing or fails its probe (a real run of `true`, 5-second deadline), Shell Calls behave as in `off` and the startup banner warns that commands run unsandboxed. `MISO_REQUIRE_SANDBOX=1` makes that a startup error, for tests and CI.
- **Denials are not interpreted.** A blocked command fails with its own stderr and exit code. The tool description lists the limits and tells the model to retry with `unsandboxed` and a reason.
- **Layering.** The backends are pure functions in `src/agent/tools/sandbox/`; only the probe and the spawn do IO. The UI never probes. It reads a `SandboxStatus` from the Protocol's Catalogs for the banner.

## Considered Options

- **LiteBox:** rejected. It has no macOS platform and an unstable API.
- **Sandboxing the whole Miso process:** rejected. There is no per-call exit, and it blocks Miso's own store and auth writes.
- **Landlock and seccomp:** rejected. It is an allow-list only, so it cannot hide secrets under a readable `/`.
- **A "retry unsandboxed?" prompt on failure:** rejected. Denials look like ordinary failures, so it would be noisy.
- **Seatbelt `(allow default)`:** rejected. launchd lets a command start processes outside the sandbox.
- **Blocking loopback:** rejected (see Decision).

## Consequences

Both backends are a fixed, narrow filter. Known limits:

- Loopback reaches local services (databases, an sccache server that compiles outside the sandbox).
- Unix sockets under `/tmp` and `TMPDIR` are reachable (an ssh ControlMaster, a manually started ssh-agent). Narrowing the socket roots is follow-up `miso-jrn2.11`.
- Writable caches can be poisoned, and `.git/hooks` inside the workspace can be planted and later run by git outside the sandbox.
- Secrets created after the daemon starts are not masked, because the list is resolved once per root.
- On macOS only `lsd` and `launchservicesd` are unreachable; other launchd services stay reachable. On Linux the runtime directory is hidden.
- `sandbox-exec` is deprecated by Apple and may be removed.
- The `read`, `write` and `edit` tools are not sandboxed.
- The secret list is fixed and the env scrub is by name, so `DATABASE_URL` and `*_PAT` pass through.
- Commands that need the network (`cargo fetch`, `npm install`) need an Unsandboxed Request. So does a signed git commit, because the signing key lives in `~/.gnupg` or the ssh agent; the model is told not to bypass signing.
- Linux needs `bwrap` on PATH and unprivileged user namespaces, which Ubuntu 24.04 restricts through AppArmor.
- The default `on` changes behaviour for existing users: fewer prompts, more blocked commands.
- A mode saved mid-run shows in a later Client's banner before a live root restarts; follow-up `miso-jrn2.12`.

An older Client ignores `justification` and shows an Unsandboxed Request as an ordinary prompt without its reason, but the empty offer means it has no always-allow, and the Daemon refuses a Remember. `MIN_SUPPORTED` stays `0.1.0` until the first release (ADR-0006, ADR-0015). Permission Rules and the Workspace Guard still prevent mistakes in `prompt` and `off` modes and remain not a security boundary.
