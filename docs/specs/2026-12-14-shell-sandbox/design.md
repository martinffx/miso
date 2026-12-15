# Shell Sandbox

## Problem
- Shell Calls run unsandboxed with Miso's full authority and environment (ADR-0001). Permission Rules and the Workspace Guard reduce prompts but are not a boundary (ADR-0004, ADR-0005).
- The user wants fewer prompts without granting the model full authority, and protection against mistakes after approval.
- Today: approve each call or write rules, and the call then runs with full authority.

## Scope
- **In:**
  - an OS-native sandbox for Shell Calls: Seatbelt (`sandbox-exec`, deny-by-default) on macOS, bubblewrap on Linux
  - `[sandbox] mode = on|prompt|off`
  - writes only in the Workspace Root, temp dirs and user cache dirs, except Protected Paths (the workspace `.git`, its `gitdir:` target, the git common dir and `.miso/`), which are read-only
  - external network blocked, loopback allowed
  - built-in secret paths and the user runtime dir unreadable
  - credential env vars scrubbed
  - a model-made Unsandboxed Request that always reaches the user
  - fallback with a banner warning when no backend is available
  - CI that runs the sandbox tests
- **Out:**
  - sandboxing read/write/edit tools (they only refuse Protected Paths, in every Sandbox Mode)
  - configurable secret lists, write roots or network allow-lists
  - LiteBox
  - Windows
  - per-call network-only exceptions

## User Stories
- US-1 (must) In `on` mode, a Shell Call without `unsandboxed` runs sandboxed without a gate. The Workspace Guard and Permission Rules don't apply, and Auto Approval doesn't review it.
- US-2 (must) In `prompt` mode, gating is unchanged (rules, guard, Auto Approval), and the approved call runs sandboxed.
- US-3 (must) Inside the sandbox:
  - writes fail outside these roots: the Workspace Root, `/private/tmp` (macOS) or `/tmp` (Linux), the Client's `TMPDIR`, `~/.cache`, `~/Library/Caches`, `~/.cargo/registry` and `~/.cargo/git`
  - connections to non-loopback addresses fail; binding and connecting on localhost work
  - these can't be read or written: `~/.ssh ~/.aws ~/.gnupg ~/.netrc ~/.config/gh ~/.kube ~/.docker`, Miso's auth file, and on Linux `$XDG_RUNTIME_DIR` (D-Bus, the Miso daemon socket)
  - on macOS a command can't start processes outside the sandbox through launchd (`open`, `launchctl submit`)
  - env vars matching `*_KEY *_TOKEN *_SECRET *PASSWORD* AWS_*`, and `SSH_AUTH_SOCK`, are removed
- US-4 (must) A call with `unsandboxed: "<reason>"` always shows the user a Permission Prompt with "Run unsandboxed" and the reason, and no always-allow option. The Decision Model never rules on it, and no Permission Rule (Default, Config or Session) approves it. If approved, it runs unsandboxed with the full env (ADR-0001).
- US-5 (must) If the backend is missing or fails its probe, the banner warns once and Shell Calls behave as in `off` mode.
- US-6 (must) Protected Paths are read-only for a sandboxed Shell Call on both backends: the workspace `.git` (a directory, or a `.git` file and its resolved `gitdir:` target), the git common dir and `.miso/`. A missing `.miso/` can't be created either (on Linux an empty `.miso/` may appear). The `write` and `edit` tools refuse a path under them, whatever the Sandbox Mode. Every git write (add, commit, checkout, stash, fetch) therefore needs an Unsandboxed Request; `make test` in this repo still passes sandboxed. (Replaces "`git commit` works from a worktree", by user decision.)
- `off` mode, or no backend: today's behaviour exactly. A supplied `unsandboxed` is a tool input error, because it is advertised only when a sandbox is active.

## Constraints
- Unix only. Linux needs `bwrap` on PATH and unprivileged user namespaces. Ubuntu 24.04 restricts them through AppArmor.
- `sandbox-exec` is deprecated by Apple but still ships and works.
- 1000-line file limit: shell.rs is 917 lines, config.rs 915 and agent_loop.rs 983, so new code goes in new modules.
- ADR-0003 parse-don't-validate. ADR-0008 layering: the UI never sees or probes the backend; it reads the sandbox status over the Protocol.

## Context
- Spawn: `spawn_shell` (src/agent/tools/shell.rs:584): `$SHELL -c cmd`, `env_clear().envs(ClientEnv)`, cwd Workspace Root, `ProcessGroup::leader` + `KillOnDrop` (process-wrap).
- Gate: `ShellTool::approval_for` (shell.rs:65) → `ShellPermissions::evaluate` (shell_permissions.rs:375) → `Verdict { Permitted | Prompt{offer} }`. The guard is `WorkspaceScope::leaves_workspace` (workspace_scope.rs:104).
- Shell input: `RawShellInput` (src/agent/shell.rs) has `deny_unknown_fields`, and the UI projection parses it as well.
- Request: `ApprovalRequest`/`ShellApproval` (src/tool/context.rs:69-85). The UI `Choice` is in permission_prompt.rs:40.
- feat/automode:
  - `GateReview { Manual | Reviewing | Escalated }`, `Approver::Model`, `/auto`, and Decision Model review (`begin_reviews`).
  - `prompt_decisions::recheck` auto-approves a waiting call that a newly added rule permits.
  - It uses the term "escalate", so this spec avoids it.
- Daemon: shells spawn in the daemon process with each Session's captured Client env. HOME and TMPDIR come from that env, so the sandbox applies at spawn.
- Gotchas:
  - worktrees keep their `.git` data in the main repo, outside the Workspace Root; it is read-only like the rest of the filesystem
  - macOS `/tmp` is a symlink to `/private/tmp`, and Seatbelt needs canonical paths
  - `~/.netrc` and `auth.json` are files, and bwrap's `--tmpfs` can't mask a file
- Tested on macOS during planning:
  - under `(deny network*)`, binding to 127.0.0.1 fails, which breaks this repo's wiremock and daemon tests
  - `/dev/stderr` writes need an explicit allow
  - `(allow network* (local ip …))` let a connect to 1.1.1.1 through
- T0 spike (macOS 26, `sandbox-exec -p`). The profile below passes `make test` (a fresh `cargo build --all-targets` too), a `git commit` in a worktree, loopback HTTP, and `echo x >&2`/`> /dev/stderr`. It blocks `curl https://example.com`, a connect to 1.1.1.1, `open -g -a TextEdit`, `launchctl submit`, reading `~/.netrc`/`~/.ssh`/auth, and writing `$HOME/x`:
  - base allow-list: `process-exec process-fork`, `signal (target same-sandbox)`, `sysctl-read`, `file-read*`
  - mach-lookup: only `com.apple.system.opendirectoryd.libinfo`. Without it, getpwuid fails, so `whoami` prints 501, `~user` and Python `pwd` break. make, cargo, rustc, cc, ld and git all work without any mach-lookup; their other denied lookups (notification_center, logd, configd, dirhelper, diskarbitrationd, coreservicesd, analyticsd) are harmless. No lsd/launchservicesd, so `open` and `launchctl` fail.
  - DNS goes through mDNSResponder (mach), so external names don't resolve. `localhost` still resolves through /etc/hosts.
  - cargo also writes the lock files `~/.cargo/.package-cache`, `.package-cache-mutate`, `.global-cache` and `.global-cache-journal`. They are `literal` write rules next to the cache roots.
  - Unix sockets need separate rules from `ip`. Daemon tests bind in `$TMPDIR` and `/private/tmp` (short `sun_path`). Each path needs its own `(local unix-socket …)`/`(remote unix-socket …)`: two subpaths in one `unix-socket` filter only honoured the first. A fixed last rule denies `/private/tmp/com.apple.launchd.*` sockets (the ssh-agent listener on older macOS); on macOS 26 the listener is under `/private/var/run/com.apple.launchd.*`, outside every socket root, so `(deny default)` already blocks it. The Miso daemon socket (`~/.local/state/miso`) is outside every socket root.
  - `/dev`: the literals plus `(regex #"^/dev/fd/")` are enough. `file-ioctl` wasn't needed, but every check ran without a tty, as Shell Calls do (piped).
  - unexpected: setuid binaries (`ps`, `pkill`) can't exec. zsh prints `nice(5) failed` for `cmd &` (harmless). Background children outlive the sandboxed shell unless the process group is killed.
  - template (`<H>` = canonical HOME, `<TMP>` = canonical TMPDIR, `<ROOT>`, `<PROT>` = a Protected Path (`<ROOT>/.git`, its gitdir target, the common dir, `<ROOT>/.miso`); secrets that don't exist are dropped; `<A>` = an anchor: `<ROOT>` and every ancestor directory of a Protected Path or a secret; an untrusted policy has no write roots, no `<PROT>` and no write-file literals, so the `file-write*` allow keeps only the `/dev` entries):

    ```scheme
    (version 1)
    (deny default)
    (allow process-exec process-fork)
    (allow signal (target same-sandbox))
    (allow sysctl-read)
    (allow file-read*)
    (allow mach-lookup (global-name "com.apple.system.opendirectoryd.libinfo"))
    (allow file-write*
      (subpath "<ROOT>") (subpath "/private/tmp") (subpath "<TMP>")
      (subpath "<H>/.cache") (subpath "<H>/Library/Caches")
      (subpath "<H>/.cargo/registry") (subpath "<H>/.cargo/git")
      (literal "<H>/.cargo/.package-cache") (literal "<H>/.cargo/.package-cache-mutate")
      (literal "<H>/.cargo/.global-cache") (literal "<H>/.cargo/.global-cache-journal")
      (literal "/dev/null") (literal "/dev/stdout") (literal "/dev/stderr")
      (literal "/dev/tty") (literal "/dev/zero")
      (regex #"^/dev/fd/"))
    (deny file-write*
      (regex #"^<PROT>(/.*)?$"))   ; one regex per Protected Path, regex-escaped
    (deny file-write-unlink (require-all (literal "<A>") (vnode-type DIRECTORY))) ; one per anchor A
    (allow network-bind network-inbound (local ip "localhost:*"))
    (allow network-outbound (remote ip "localhost:*"))
    (allow network-bind
      (local unix-socket (subpath "<TMP>")) (local unix-socket (subpath "/private/tmp")))
    (allow network-outbound
      (remote unix-socket (subpath "<TMP>")) (remote unix-socket (subpath "/private/tmp")))
    (deny file-read* file-write*
      (subpath "<H>/.ssh") (subpath "<H>/.aws") (subpath "<H>/.gnupg") (literal "<H>/.netrc")
      (subpath "<H>/.config/gh") (subpath "<H>/.kube") (subpath "<H>/.docker")
      (literal "<H>/Library/Application Support/miso/auth.json"))
    (deny network-bind (local unix-socket (subpath "<S>")))      ; one pair per secret S
    (deny network-outbound (remote unix-socket (subpath "<S>"))) ; (literal for a file)
    (deny network-outbound (remote unix-socket (regex #"^/private/tmp/com\.apple\.launchd\.")))
    ```
  - Miso's auth file on macOS is `dirs::data_local_dir()/miso/auth.json` = `~/Library/Application Support/miso/auth.json`, not `~/.config`.

### Research
| Concern | Existing solution | Decision | Current requirement |
|---|---|---|---|
| Spawn | `spawn_shell` | modify (takes `Run` argv/env) | US-1..3 |
| Gate | `approval_for` + `Verdict` | modify (via `plan_call`) | US-1, US-2, US-4 |
| Rules / guard | `ShellPermissions`, `WorkspaceScope` | reuse unchanged | US-2 |
| Shell input | `RawShellInput` | modify (+`unsandboxed`) | US-4 |
| Approval request | `ShellApproval` | modify (+justification, `user_only`) | US-4 |
| Rule recheck | `prompt_decisions::recheck` | modify (skip user-only) | US-4 |
| Auto Approval review | `begin_reviews` | modify (skip user-only) | US-4 |
| Permission Prompt | `Choice` | modify (label, no AlwaysAllow) | US-4 |
| Config | `RawConfig` try_from, `SavedDefaults`, /config | new `[sandbox]` section | mode |
| Env | `ClientEnv` | reuse; scrub at spawn | US-3 |
| Banner | banner.rs, `protocol::Catalogs` | modify (+`SandboxStatus`) | US-5 |
| Backend + policy | none | new | US-1..3, US-5 |
| CI | `.github/workflows/rust.yml` (ubuntu) | modify (bwrap, userns, macOS job) | US-3 |

## Architecture
New module `src/agent/tools/sandbox/`. It is a functional core plus one probe.
- `policy.rs` (pure). `SandboxPolicy { write_roots, secrets: [(path, File|Dir)], runtime_dir, protected }`. It is built per Session from:
  - the Workspace Root, temp dirs and cache dirs
  - `ProtectedPaths::of(root)` (read from the filesystem once): `<root>/.git` when present, its `gitdir:` target and common dir (`commondir` file), and `<root>/.miso`, present or not. The sandbox computes them once per root; the `write` and `edit` tools (`WorkspaceResolver::resolve_for_mutation`) share the type but re-read them on every call, and also refuse a first component `.git` or `.miso` in any case
  - the built-in secret list and the Miso auth path
  - the Client's HOME, TMPDIR and XDG_RUNTIME_DIR

  Paths are canonical, and secrets that don't exist are dropped. `scrub_env(&ClientEnv) -> ClientEnv`.
- `seatbelt.rs` (pure). Policy → SBPL profile:
  - `(deny default)`, plus the spike's allow-list
  - `(allow file-write* (subpath …))` for the write roots, `/dev/null|stdout|stderr|tty|zero` and `/dev/fd/*`
  - `(deny file-write* (regex …))` after it, one regex-escaped `^path(/.*)?$` per Protected Path, so create, rename and write under them fail
  - `(deny file-write-unlink (require-all (literal …) (vnode-type DIRECTORY)))` for the Workspace Root and each ancestor of a Protected Path or a secret, so neither the root nor `~/.config` can be renamed away
  - loopback only: `(allow network-bind network-inbound (local ip "localhost:*"))` and `(allow network-outbound (remote ip "localhost:*"))`
  - `(deny file-read* file-write* …)` for the secrets, then a `network-bind` and `network-outbound` unix-socket deny per secret, then a fixed deny of `/private/tmp/com.apple.launchd.*` sockets

  Argv: `sandbox-exec -p <profile> $SHELL -c cmd`.
- `bwrap.rs` (pure). Policy → `bwrap`:
  - `--ro-bind / / --dev /dev --proc /proc`
  - `--bind-try r r` for each write root and write file (they may not exist yet), then `--bind-try` on each anchor directory (the root and every ancestor of a Protected Path under a write root) so it can't be renamed
  - after the binds and before the masks: `--ro-bind-try p p` for each present Protected Path, and `--perms 555 --tmpfs p --remount-ro p` for a missing `.miso`
  - masks placed after the binds: `--tmpfs` for a secret dir, `--ro-bind /dev/null <file>` for a secret file, and `--tmpfs $XDG_RUNTIME_DIR`
  - `--new-session --unshare-net --unshare-pid --die-with-parent --chdir <root> -- $SHELL -c cmd`; loopback stays up
- `probe.rs` (IO, once per daemon process). Runs the backend's real argv with `true` and returns `Availability { Seatbelt | Bubblewrap | Unavailable(reason) }`. With `MISO_REQUIRE_SANDBOX=1`, Unavailable is a startup error; this is for tests and CI.
- `plan.rs` (pure). `plan_call(mode, &Availability, &Containment, Verdict) -> Result<CallPlan { gate, run }, InputError>`:
  - active + `Unsandboxed(j)` → user-only gate with justification, no offer → `Run::Unsandboxed`
  - `on` + available + `Sandboxed` → no gate → `Run::Sandboxed`
  - `prompt` + available + `Sandboxed` → gate from `Verdict` → `Run::Sandboxed`
  - `off`, or unavailable, + `Sandboxed` → gate from `Verdict` → `Run::Unsandboxed` (today)
  - not active + `Unsandboxed` → `Err` (tool input error)
- `Run::command(shell, env, cmd) -> Command` owns the argv and the env (scrubbed when sandboxed). `spawn_shell` keeps only the process-group and pipe wiring.
- Edges:
  - config: `[sandbox] mode` → `SandboxMode` (new `src/config/sandbox.rs`)
  - tool input: `unsandboxed` → `Containment { Sandboxed | Unsandboxed(Justification) }` in `src/agent/shell.rs`
  - `Justification` deserializes through its parser
- `ShellSandbox { mode, availability, policy }` is built in `start_root` (daemon host, already in `spawn_blocking`) and held on `Root` next to `shell_permissions`. Child registries (`for_child`) share the same tool and so the same sandbox. `workspace_tools` (test builders) uses an off sandbox.
- IO lives only in `probe.rs` and the spawn.

| Existing module | Gains |
|---|---|
| agent/tools/shell.rs | `ShellSandbox` field, `plan_call`, spawn via `Run::command`. Live-output code moves to `tools/shell/output.rs` to stay under 1000 lines |
| agent/shell.rs | `unsandboxed` input field; `sandbox_active` flag on the tool definition |
| tool/context.rs | `ShellApproval.justification`, `user_only()` |
| prompt_decisions.rs, review_outcomes.rs | skip `user_only()` calls |
| ui permission_prompt.rs | "Run unsandboxed" + reason, no AlwaysAllow |
| protocol message.rs, daemon host.rs | `SandboxStatus` in `Catalogs`; host builds `ShellSandbox` |
| ui banner.rs, startup metadata | sandbox state or unavailable warning |
| config, settings, config_prompt | `sandbox: SandboxMode`, /config entry (applies on restart) |

Test seams:
- policy → profile/argv goldens, including file and dir secrets
- a `plan_call` truth table
- ShellTool through the scheduler with an injected `Availability`
- loop integration: an Unsandboxed Request stays waiting despite a matching rule and is never reviewed
- OS integration tests, required in CI via `MISO_REQUIRE_SANDBOX=1`:
  - writes outside fail
  - external connect fails, loopback works
  - secrets are unreadable
  - the env is scrubbed
  - `$XDG_RUNTIME_DIR/bus` is hidden (Linux)
  - launchd is denied (macOS)
  - `git commit` in a worktree succeeds

Terminology (for CONTEXT.md during implementation): **Sandbox**, **Sandbox Mode**, **Unsandboxed Request**, **Justification**. _Avoid_: "escalation" (it means Auto Approval's escalation).

ADR-0017 during implementation: OS-native shell sandbox. It amends:
- ADR-0001: sandboxed by default
- ADR-0004: rules apply only to gated calls, and never approve an Unsandboxed Request
- ADR-0005: the guard is skipped for sandboxed calls in `on` mode

## Directory Trust
Added in review round 1 (B3). A Workspace Root with no saved decision, or an untrusted one, gets a read-only Sandbox; HOME and its ancestors are never trusted. The decision is saved as `[projects."<root>"] trust` and a change applies from the next Session. Design: [directory-trust.md](directory-trust.md).

## API Design
- Shell tool input: optional `unsandboxed: string` (trimmed, non-empty, ≤500 chars), advertised only when a sandbox is active. The tool description lists the sandbox limits and says to retry with `unsandboxed` and a reason when blocked. A value that fails to parse, or one sent while no sandbox is active, is a tool input error.
- Sandbox denials surface as the command's own stderr and exit code. Miso does not reinterpret them.
- Daemon Protocol:
  - `justification` on `ShellApproval`
  - `SandboxStatus { On(Backend) | Prompt(Backend) | Unavailable(reason) | Off }` in `Catalogs`, with `Off` the serde default (the mode is in the variant)
  - `MIN_SUPPORTED` stays `0.1.0` until the first release, which must cover `justification` and Directory Trust (decisions.md, T6). An old Client ignores `justification` but sees an empty offer, so it shows no always-allow and the Daemon refuses a Remember.

## Data Model
- `miso.toml`: `[sandbox] mode = "on"|"prompt"|"off"`, default `on`. An unknown value warns and uses `on`. Editable in /config; the change applies on restart.
- Session Log: `ShellApproval.justification: Option<Justification>` with `#[serde(default)]`. No other new Session state, and whether a call ran sandboxed is not stored.

## Trade-offs
- Rejected:
  - LiteBox: no macOS platform, unstable API
  - sandboxing the whole process: no per-call exit, and it blocks Miso's own store/auth writes
  - Landlock + seccomp: allow-list only, so it can't hide secrets under a readable `/`
  - a "retry unsandboxed?" prompt on failure: noisy, since denials look like ordinary failures
  - Seatbelt `(allow default)`: launchd lets commands escape the sandbox
  - blocking loopback: breaks local test servers, and the backends would differ
- Limitations:
  - `sandbox-exec` may be removed by Apple
  - read/write/edit tools are not sandboxed
  - the secret list is fixed, and env-scrub misses like `DATABASE_URL` or `*_PAT` remain
  - network-needing commands (`cargo fetch`, `npm install`) need an Unsandboxed Request
  - loopback lets sandboxed commands reach local services (databases, an sccache server that compiles outside the sandbox)
  - writable cache dirs can be poisoned
  - the default `on` changes behaviour for existing users: fewer prompts, but more blocked commands

## Open Questions
None blocking. The T0 spike fixes the exact deny-default allow-list.
