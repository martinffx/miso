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
- **Backends.** macOS runs `sandbox-exec` with a Seatbelt profile that denies by default and allows only what builds need (reads, process exec, one mach lookup, `com.apple.system.opendirectoryd.libinfo`, for user names). Linux runs `bwrap` with a read-only root, the write roots bound, secrets masked, new net and pid namespaces and a new terminal session (`--new-session`). The policy is built once per root Session from the Client's HOME, TMPDIR and XDG_RUNTIME_DIR, the Daemon's runtime dir, and the profile or argv is a pure function of it.
- **Writes** depend on Directory Trust (below). In a trusted root they are allowed only in the Workspace Root, `/tmp` (`/private/tmp` on macOS), the Client's `TMPDIR`, `~/.cache` (and `~/Library/Caches` on macOS), `~/.cargo/registry`, `~/.cargo/git` and the four cargo lock files under `~/.cargo`. An untrusted or undecided root, and always HOME and its ancestors, get a read-only Sandbox instead: no write roots (not even the root, `/tmp` or `TMPDIR`), no Protected Paths (with no write roots there is nothing to protect), secrets still masked, and the fixed `/dev/null` and `/dev/stdout` still writable. Any write needs an Unsandboxed Request.
- **Directory Trust.** The user's decision for a Workspace Root is saved in `miso.toml` as `[projects."<canonical root>"] trust = "trusted" | "untrusted"`; only the Daemon writes it. A root with no decision is untrusted. HOME and its ancestors, including `/`, are never trusted: they get no prompt, a hand-edited `trusted` for them is ignored, and the banner says so. At startup, when the Sandbox is active (`on` or `prompt`) and the root is undecided, the TUI shows the Trust Prompt ("Trust this folder?"); `/trust` shows it again. A decision applies from the next Session (`/clear` or restart); if the answered Session has no turns yet, the UI starts a fresh one so the answer applies at once. Trust governs only the Sandbox: `.miso/` config still loads. With no active Sandbox nothing is prompted at startup, and `/trust` says it has no effect yet. The Daemon derives the trust of a root when it starts it. See `docs/specs/2026-12-14-shell-sandbox/directory-trust.md`.
- **Protected Paths.** The workspace `.git` (a directory, or a file with its resolved `gitdir:` target), the git common dir and `.miso/` are read-only inside the Sandbox on both backends, even under a write root; a missing `.miso/` cannot be created (on Linux an empty `.miso/` may appear). A sandboxed command could otherwise plant a git hook, git config or agent definition that later runs with full authority. The `write` and `edit` tools refuse a path under them in every Sandbox Mode. Every git write (add, commit, checkout, stash, fetch) therefore needs an Unsandboxed Request.
- **Network.** External network is blocked and loopback is allowed. Blocking loopback breaks local test servers, and macOS Seatbelt cannot give a command a private loopback. On macOS the sandbox shares the host loopback, so local services (databases, an sccache server) are reachable. On Linux `--unshare-net` gives a private loopback, so host services are not reachable. Unix sockets are allowed under `/tmp` and `TMPDIR`, since the daemon tests bind there. On macOS they are allowed only under those socket roots.
- **Secrets.** The whole filesystem is readable except the listed secrets, so `~/.npmrc`, `~/.git-credentials`, other cloud CLI config and Miso's session store can be read. `~/.ssh ~/.aws ~/.gnupg ~/.netrc ~/.config/gh ~/.kube ~/.docker` and Miso's auth file can be neither read nor written. The Daemon's runtime dir (its socket and lock, `$XDG_RUNTIME_DIR/miso` or else the state dir) is always masked: a tmpfs on Linux, a Seatbelt deny of file access and unix-socket connects on macOS. On Linux the Client's `$XDG_RUNTIME_DIR` (D-Bus) is also hidden, but only when it is set. On macOS every mach lookup except `com.apple.system.opendirectoryd.libinfo` is denied, so `open` and `launchctl submit` fail. The sandboxed env drops `*_KEY`, `*_TOKEN`, `*_SECRET`, `*PASSWORD*`, `AWS_*` and `SSH_AUTH_SOCK`.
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

- On macOS loopback reaches local services (databases, an sccache server that compiles outside the sandbox). On Linux the loopback is private.
- Unix sockets under `/tmp` and `TMPDIR` are reachable (an ssh ControlMaster, a manually started ssh-agent). Narrowing the socket roots is follow-up `miso-jrn2.11`.
- Writable caches can be poisoned.
- Protected Paths are resolved once per root Session: a nested `.git`, or a `.git` that appears later by other means than a sandboxed call, is not protected. A missing `.git` is protected like a missing `.miso`, so a sandboxed `git init` fails (it needs an Unsandboxed Request) and the Daemon's own `git` probe cannot be made to run a planted `core.fsmonitor`. The file tools re-read Protected Paths on every call and match the first path component `.git`/`.miso` in any case, so `.MISO` cannot create `.miso` on a case-insensitive volume. Seatbelt matches paths case-insensitively on APFS, so `.GIT` is no bypass there.
- The Workspace Root, and every ancestor of it or of a Protected Path under a write root, cannot be renamed, so `mv root x` cannot move `.git` out of its protection. Seatbelt denies `file-write-unlink` on each of those directories (and on every ancestor of a secret, so `mv ~/.config ~/.c2` cannot expose `gh/hosts.yml`); on Linux bwrap binds each of them as a mount point of its own (a rename fails with `EBUSY`) before the read-only binds, so they stay in place even when the root sits under `/tmp` or another write root. bwrap binds present Protected Paths with `--ro-bind-try`, so one removed after the policy was built does not abort every call.
- On Linux a missing `.git` or `.miso` leaves an empty `.git/` or `.miso/` in the workspace, and it hides a real one created later (for example by an Unsandboxed Request) until the root restarts. An empty `.git/` is not a repository to git, but `has_git_ancestor` in `src/project.rs` counts it as one.
- Secrets created after the daemon starts are not masked, because the list is resolved once per root.
- On Linux, unix sockets outside the masked dirs stay reachable (for example `/run/docker.sock`, the system D-Bus); follow-up `miso-jrn2.14`.
- `sandbox-exec` is deprecated by Apple and may be removed.
- The `read`, `write` and `edit` tools are not sandboxed. "Read-only" for an untrusted folder covers Shell Calls only: the write and edit tools prompt as before.
- Trust is keyed by canonical root path. A linked worktree or a moved folder is a different root, so it asks again.
- An Unsandboxed Request is user-only through the loop's recheck and the review filters; a refusal at the decider level is follow-up `miso-jrn2.13`.
- The secret list is fixed and the env scrub is by name, so `DATABASE_URL` and `*_PAT` pass through.
- Commands that need the network (`cargo fetch`, `npm install`) need an Unsandboxed Request. So does every git write, since Protected Paths are read-only.
- Linux needs `bwrap` on PATH and unprivileged user namespaces, which Ubuntu 24.04 restricts through AppArmor.
- The default `on` changes behaviour for existing users: fewer prompts, more blocked commands.
- A mode saved mid-run shows in a later Client's banner before a live root restarts; follow-up `miso-jrn2.12`.

An older Client ignores `justification` and shows an Unsandboxed Request as an ordinary prompt without its reason, but the empty offer means it has no always-allow, and the Daemon refuses a Remember. `MIN_SUPPORTED` stays `0.1.0` until the first release (ADR-0006, ADR-0015), which must cover `Setting::ProjectTrust` too: an older Client cannot decode it and never asks the Directory Trust question. Permission Rules and the Workspace Guard still prevent mistakes in `prompt` and `off` modes and remain not a security boundary.
