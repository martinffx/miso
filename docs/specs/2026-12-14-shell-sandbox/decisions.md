# Unattended Decisions: shell sandbox

Tracker: beads epic `miso-jrn2`; T0..T9 are `miso-jrn2.1`..`miso-jrn2.10`.

## T0: rebase target

- **Answer:** `feat/sandbox` held an older copy of `feat/automode` plus the spec commit. Only the spec commit was replayed onto `feat/automode` (`git rebase --onto feat/automode 40ce0181`), then force-pushed with lease once, as authorized at Start.
- **Why:** every other commit was an older copy of an automode commit; the tree differed from `feat/automode` by 6 files.
- **Source:** Start

## T0/US-6: signed commits fail sandboxed

_Superseded by the user's Protected Paths decision below: every git write needs an Unsandboxed Request._

- **Answer:** US-6 holds for unsigned commits. A signed commit (`commit.gpgsign`, any `gpg.format`) needs `~/.gnupg` or the ssh agent, both masked by US-3, so it needs an Unsandboxed Request; `off` mode is unchanged. The T5 OS test commits with `-c commit.gpgsign=false` (existing fixture pinning) and keeps the main repo outside every temp write root so the git common dir rule is exercised. The tool description's sandbox limits say signing needs `unsandboxed` and must never be bypassed with `--no-gpg-sign` or `-c commit.gpgsign=false`. ADR-0018 and docs/usage.md list the limit.
- **Why:** US-3 is a must and US-6 a should; carving out the gpg agent would let any sandboxed command sign or decrypt. Fixture pinning follows src/project.rs `test_git`.
- **Source:** Loop batch 1 (Resolver)

## T0: extra launchd ssh-agent socket deny

- **Answer:** Keep the fixed last rule `(deny network-outbound (remote unix-socket (regex #"^/private/tmp/com\.apple\.launchd\.")))`. seatbelt.rs emits it after the secret denies (not from the policy); the T2 golden asserts it is last. No OS test (no macOS 26 path matches). design.md Context notes that macOS 26 keeps the listener under `/private/var/run`, already denied by default.
- **Why:** It only tightens the profile, and it offsets the spike's `/private/tmp` socket allow on older macOS.
- **Source:** Loop batch 1 (Resolver)

## T0: unix sockets under /tmp and TMPDIR stay reachable

- **Answer:** Keep the spike's socket roots (daemon tests need them). ADR-0018 (T9) lists the exposure next to "loopback reaches local services"; follow-up `miso-jrn2.11`.
- **Why:** Narrowing socket roots changes the design; the user decides.
- **Source:** Loop batch 1 (Resolver)

## T1: cargo lock files and missing write roots

- **Answer:** `SandboxPolicy` carries `write_files` (the four cargo lock files under `~/.cargo`) next to `write_roots`, and `socket_roots` (system temp dir and TMPDIR) for the unix-socket rules. Write roots that don't exist yet (e.g. no `~/.cache`) are kept, canonical by their deepest existing ancestor; bwrap binds them with `--bind-try`. Secrets that don't exist are dropped, as designed.
- **Why:** the T0 spike found cargo writes those files directly under `~/.cargo` and the daemon tests need temp-dir sockets; bwrap fails on a missing `--bind` source.
- **Source:** Loop batch 1

## T3: exhaustive match on Setting outside the plan's files

- **Answer:** T3 also edits `src/ui/store/agent/remote/tests.rs` (the `SavedDefaults` literal in `saved()`), the config tests under `src/config/tests/`, and `src/agent/agent_loop/active_choice.rs` (`Agent::apply_setting`): `Setting::SandboxMode(_)` joins the arms that return `Change::Applied`, since the mode applies on restart. If `config_prompt.rs` (925 lines) would cross 1000 lines, the new row's helpers move to a new sibling module under `src/ui/realm/components/config_prompt/`.
- **Why:** the plan's file list missed the exhaustive match at active_choice.rs:207-232; the crate doesn't compile without it. There is no `daemon` Cargo feature, so the serde derives are unconditional like the other settings.
- **Source:** Loop batch 1

## T4: compile-only edits in the T5 file

- **Answer:** T4 makes two mechanical edits in `src/agent/tools/shell.rs` (pass `false` for `sandbox_active`, add `justification: None` in `approval_for`) and adds `containment: Sandboxed` to the `ShellInput` literals in `src/agent/tools/shell/tests.rs`, plus `justification: None` in other test literals. The tool input error is the existing `ShellParseError`; the plan named an `InputError` that does not exist.
- **Why:** the new parameter and field don't compile otherwise; T5 still owns the wiring.
- **Source:** Loop batch 1

## T4: ShellApproval.justification is boxed

- **Answer:** `ShellApproval.justification` is `Option<Box<Justification>>`; it still serializes as a plain string or is absent.
- **Why:** the unboxed `String` grew `Item::Tool` past clippy's `large_enum_variant` limit (`make lint` fails). Boxing the field is local; boxing `Item::Tool` or allowing the lint would touch shared types.
- **Source:** Loop batch 1

## Batch 1 review: Justification control characters and bwrap --new-session

- **Answer:** `Justification` parsing strips control characters (as `normalize_command` does for commands) before the trim, empty and length checks. The bwrap argv adds `--new-session`. T5 always builds an empty offer for an Unsandboxed Request, and a `NonUtf8Path` from the Seatbelt builder fails the call closed. ADR-0018 (T9) also lists: secrets created after the daemon starts, and `.git/hooks` planted inside the workspace.
- **Why:** the model controls the Justification, which the Permission Prompt shows; without `--new-session` a sandboxed command shares the controlling terminal (TIOCSTI). Both only tighten the design.
- **Source:** Loop batch 1 gate

## T5: wiring shape

- **Answer:** `ShellSandbox` is an enum (`Off | Unavailable(reason) | Active{mode, availability, policy}`) in `sandbox/launch.rs`, so a policy exists only while a backend is active. `Availability::Bubblewrap` carries the bwrap path resolved once from the daemon's PATH, and the spawn uses it. `runtime_tools` takes a `ShellGate { permissions, sandbox }` (clippy's argument limit). The daemon test registry (`src/daemon/test_support.rs`) pins `sandbox_mode = off`, so its approval tests still park on a prompt.
- **Why:** this makes impossible states impossible (ADR-0003); the probe and the spawn resolve bwrap the same way; with the default `on`, sandboxed calls no longer prompt.
- **Source:** Loop batch 2

## T6: MIN_SUPPORTED stays at 0.1.0 until the first release

- **Answer:** `MIN_SUPPORTED` and the crate version stay `0.1.0`; the first release sets `MIN_SUPPORTED` to its own version and must cover `ShellApproval::justification` (noted on `miso-f39`). The comment on `MIN_SUPPORTED` says what an older Client shows. **Condition:** before merge, run `git ls-remote --tags origin`; if a `vX.Y.Z` tag exists, this decision no longer holds and goes back to the human.
- **Why:** release-plz sets versions (ADR-0006) and ADR-0015 ties `MIN_SUPPORTED` to releases; a value above `0.1.0` makes every dev build refuse its own daemon. An older Client ignores `justification` but sees an empty offer, so it shows no always-allow, and the Daemon refuses a Remember: the gap is display only. Same call as provider-cloudflare T11.
- **Source:** Loop batch 2 (Resolver)

## T7: SandboxStatus carries the mode

- **Answer:** `SandboxStatus { On(SandboxBackend) | Prompt(SandboxBackend) | Unavailable(String) | Off }` with `Off` as the serde default, in place of the design's `Active(Backend)`. The daemon derives it in `src/daemon/host.rs` from the saved mode and the cached probe; Off never probes. There is no in-process path, so `selection_metadata` fills it from `Catalogs` only.
- **Why:** the banner shows "(on)"/"(prompt)", and the mode in the variant leaves no Active+Off state; `src/agent` doesn't import protocol types. Minor limit: a mode saved mid-run shows in a later Client's banner before a live root restarts.
- **Source:** Loop batch 2

## Batch 2 review: probe deadline, ActiveMode and the catalogs status

- **Answer:** The probe has a 5s deadline and is killed on timeout (`Unavailable("probe timed out")`). `ShellSandbox::Active` holds `ActiveMode { On, Prompt }` and `plan_call` takes `Option<ActiveMode>`, so there are no placeholder arguments. `Host::catalogs` reads only an already-cached probe (`cached_availability`) and reports `Off` until a sandboxed root has probed, so it never probes on an async thread. Linux-run tests create their dirs under `target/`, not `/tmp` (a write root). The CI sysctl tolerates a missing key.
- **Why:** the batch 2 review found the Linux job red and an `Active{Off}` state (ADR-0003). Probing from catalogs under `spawn_blocking` would need daemon server files; follow-up `miso-jrn2.12` reads the live root's sandbox instead.
- **Source:** Loop batch 2 gate

## Batch 3 review: the Daemon's runtime dir is masked on both backends

- **Answer:** `SandboxPolicy` masks the Daemon's runtime directory (`fs_private::runtime_dir()`, the dir holding its socket and lock, resolved in the daemon process) as a Dir secret, so bwrap mounts a tmpfs over it and Seatbelt denies it, whether or not `XDG_RUNTIME_DIR` is set. ADR-0018 and docs/usage.md are corrected: the whole filesystem is readable except the listed secrets; on Linux loopback is private (`--unshare-net`) and unix sockets outside the masked dirs (docker, system D-Bus) stay reachable; on macOS every mach lookup but `opendirectoryd.libinfo` is denied; `--new-session` is a new terminal session, not a namespace; follow-up `miso-jrn2.13` is named.
- **Why:** US-3 requires the Daemon socket unreachable; with `XDG_RUNTIME_DIR` unset the socket falls back to the state dir, which nothing masked on Linux, so a sandboxed command could reach the Daemon. Overstated protection in the docs is a security bug.
- **Source:** Loop batch 3 gate

## User decisions (grill, 2026-12-14): Protected Paths in this PR

- **Answer (user):** No open gap blocks the PR; `miso-jrn2.11`–`.14` stay follow-ups, and `.14` follows Codex (a seccomp filter blocking unix-socket connect/bind, which also closes `.11`). In this PR, the workspace `.git` (dir or `gitdir:` file and its target), the git common dir and `.miso/` are Protected Paths: read-only for sandboxed Shell Calls on both backends, with a missing `.miso/` blocked too (on Linux an empty `.miso/` may appear), and the write/edit tools refuse them. Every git write then needs an Unsandboxed Request; this replaces US-6 and the T0/US-6 entry above.
- **Why:** a writable `.git` or `.miso/` lets a sandboxed command plant hooks, git config or agent definitions that later run with full authority; Codex protects `.git` and `.codex` the same way.
- **Source:** user, during the grill after batch 3

## T10 review: root rename, ro-bind-try, case and refusal wording

- **Answer:** Seatbelt denies `file-write-unlink` on the Workspace Root and every ancestor of a Protected Path (as Codex's root anchor denies do), so renaming the root no longer escapes the protection. bwrap binds Protected Paths with `--ro-bind-try`. The file tools compare the first component under the root case-insensitively, so `.MISO` can't create `.miso` on a case-insensitive volume. The refusal says to use the shell tool, setting `unsandboxed` when a sandbox is active. ADR-0018 drops the false `.GIT` claim (Seatbelt matching is case-insensitive on APFS) and notes the empty `.miso` a missing one leaves on Linux, which hides a later real one until the root restarts.
- **Why:** the T10 review reproduced a hook planted via `mv <root> x`; a missing `--ro-bind` source aborts every sandboxed call.
- **Source:** T10 gate

## Finish review round 1: blocking findings

- **Answer:**
  - B1: Seatbelt anchors the ancestors of every secret too, not just the root and the Protected Paths, so renaming `~/.config` can't expose `gh/hosts.yml`.
  - B2: bwrap always binds the Workspace Root as its own mount, never pruned under another write root, and binds every anchor directory under a write root before the read-only binds, so on Linux the root and the Protected Path ancestors can't be renamed.
  - B3 (user): a Directory Trust prompt, in this PR, like Codex's. Opening a Workspace Root with no saved decision asks "Trust this folder?". The decision is saved as `[projects."<path>"] trust` in miso.toml. An untrusted folder gets a read-only sandbox, with no write roots, so writes need an Unsandboxed Request; a trusted one gets the workspace-write sandbox. HOME and its ancestors are never trusted. Trust governs only the sandbox, and `.miso/` project config still loads. `/trust` re-shows the prompt, and a change takes effect from the next Session. Tracked as `miso-jrn2.16`.
  - B4 (user): a missing `.git` is protected like a missing `.miso`, so `git init` needs an Unsandboxed Request and the Daemon's own `git` probe can't run a planted `core.fsmonitor`.
- **Why:** each was reproduced or reasoned in review round 1; B3 and B4 needed the user.
- **Source:** Finish review round 1 (user for B3, B4)
- **Note:** on Linux the empty read-only `.git/` that B4 leaves behind must not count as a repo, so `has_git_ancestor` ignores an empty `.git` dir.

## Finish review round 2: user decisions

- **Answer:**
  - An untrusted root gets a private, empty temp dir per Shell Call as its only write root (TMPDIR points at it, removed after the call); shared `/tmp` stays read-only, so here-docs work.
  - An untrusted root gets no network on macOS, localhost included, matching Linux.
  - The Trust Prompt keeps "Trust" as its default, as Codex does.
  - A missing `.git` in each ancestor of the root that lies under a write root is protected too, so a sandboxed `git init /tmp` can't plant `core.fsmonitor` for Miso's git probe. _Superseded by Finish review round 3 below._
- **Source:** user, Finish review round 2

## Finish review round 3: Miso's own git replaces the ancestor `.git` rule

- **Answer:** Miso's own git calls from a Workspace Root are hardened instead: `GIT_CEILING_DIRECTORIES` is set to the root's parent and `-c safe.bareRepository=explicit` is passed, so git can't discover a repo planted in a parent folder, whether as `.git` or as an implicit bare repo. The ancestor `.git` rule from round 2, with its bwrap mounts and tests, is deleted. A missing `.git` at the root itself stays protected.
- **Why:** review round 3 confirmed that the ancestor rule missed write roots that are themselves ancestors (macOS `$TMPDIR`), stopped working on Linux from the second Session, could break bwrap on unwritable ancestors, and was bypassed by an implicit bare repo. This supersedes the ancestor bullet of "Finish review round 2".
- **Limit:** only Miso's own git calls are protected; a git command the user later runs in a parent folder could still find a planted repo.
- **Superseded (2026-12-16, miso-jrn2.19):** both settings are replaced by naming the repo (`--git-dir=.git --work-tree=.`). Git before 2.38 ignores `safe.bareRepository`, and a ceiling path containing `:` is not applied.
- **Source:** user, Finish review round 3

## Finish review round 4: no Miso git until trusted

- **Answer:** while a Sandbox is active (`on` or `prompt`), Miso runs its own git calls (the git status probe, file search's changed paths) only in a trusted Workspace Root. An untrusted or undecided root shows no git status until the user trusts it. With Sandbox Mode `off` or no backend, behaviour is unchanged.
- **Why:** review round 4 reproduced that a repo planted in a parent folder becomes the Workspace Root on the next launch (launch discovery can't be hardened without breaking launches from a repo subdirectory), and Miso's startup git probe then ran its `core.fsmonitor`. The planted root is a new path, so it is undecided: the Trust Prompt names it before any git runs. This narrows the round 3 limit.
- **Source:** user, Finish review round 4

## User decision (2026-12-26): the whole repo is writable

- **Answer (user):** in a trusted Workspace Root that is a git checkout, a sandboxed command may write anywhere in the repo: the main checkout and every linked worktree, whichever of them Miso was started in and wherever the worktrees are. No new setting; an untrusted root stays read-only. Every checkout keeps its `.git` data and `.miso/` read-only, and the hooks folder is read-only too. HOME, its ancestors and `/` are never added.
- **Why:** in a linked worktree `bd` failed, because its database is in the main checkout's `.beads`.
- **Choices made while building:** links are read as files and believed only when both ends agree; `git config` is run for `core.hooksPath`, `core.bare` and `core.worktree`, because includes and config scopes are git's to resolve; any doubt (unreadable config, no HOME) widens nothing. ADR-0018 lists the limits.
- **Source:** user
