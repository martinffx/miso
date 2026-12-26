# Directory Trust (miso-jrn2.16)

The user decided this in review round 1 (B3), following Codex's trust prompt (`codex-rs/tui/src/onboarding/trust_directory.rs`, `core/src/config/mod.rs` `set_project_trust_level_inner`). See decisions.md, "Finish review round 1".

## Rules

- A Workspace Root with no saved decision is untrusted. When the Sandbox is active (`On` or `Prompt`), the TUI asks "Trust this folder?" at startup.
- The decision is saved in the user's miso.toml as `[projects."<canonical root>"] trust = "trusted" | "untrusted"`. Only the Daemon writes the file, through `Action::SetSetting`.
- **Trusted:** today's workspace-write sandbox policy.
- **Untrusted:** a read-only sandbox.
  - No write roots, write files or socket roots, including the root, the shared `/tmp`, `$TMPDIR` and the caches.
  - Each Sandboxed Shell Call gets a fresh, empty, private temp dir as its only write root, with `TMPDIR` set to it and removed after the call, so here-documents work. One code path for both backends: a per-call 0700 dir under the Daemon's system temp dir, bound writable by bwrap (`--bind`) or allowed in the Seatbelt profile, and dropped when the child exits (`Run::command` returns it for `ShellTool::execute` to hold); `TMPPREFIX` names it for zsh.
  - No network at all, localhost included, on both backends.
  - No Protected Paths: with no write roots there is nothing to protect, and bwrap could not mount a missing `.git` or `.miso`.
  - Secrets stay masked. The fixed `/dev/null` and `/dev/stdout` literals stay writable.
  - Writes need an Unsandboxed Request.
- HOME and its ancestors, and `/` whatever HOME is, are never trusted. They get no prompt, a hand-edited `trusted` for them is ignored, and the banner explains this in one line.
- While a Sandbox is active, Miso runs no git of its own (the git status probe, file search's changed paths) in an untrusted or undecided root: the answer is `NoBranch`, as for a non-git root, so the UI drops the branch of the root before it. The Daemon decides when it starts the root, and the UI probes when it moves to another root, so the fresh Session after the answer shows git status at once. With Sandbox Mode `off` or no backend nothing changes.
- Trust governs the Sandbox and that git gate. `.miso/` config still loads. The write and edit tools are unchanged.
- `/trust` re-shows the prompt. A change applies from the next Session (`/clear` or restart).
- **First launch:** if the answered Session has no turns yet, the UI starts a fresh Session, as `/clear` does, so the answer applies at once. The save is asynchronous and a fresh root reads the config when it starts, so the UI waits (`TrustRequest::Awaiting` in `UiState.trust`, frame step `trust_answered`) until the published config shows the decision, then submits `/clear`.
- When Sandbox Mode is `off` or no backend is available, nothing is prompted at startup. `/trust` still opens, with the note "No sandbox is active, so this has no effect yet."

## Types (`src/config/trust.rs`)

```rust
#[serde(rename_all = "lowercase")]
pub enum DirectoryTrust { Trusted, Untrusted }
pub struct TrustKey(String); // absolute UTF-8 canonical root; parsed, never just validated
pub type Projects = BTreeMap<TrustKey, DirectoryTrust>; // SavedDefaults.projects, #[serde(default)]
pub enum TrustStanding {
    Untrustable,                       // HOME, an ancestor, `/`, or a non-UTF-8 path: always Untrusted
    Undecided(TrustKey),               // acts as Untrusted
    Decided(TrustKey, DirectoryTrust),
}
// TrustStanding::of(root, home, &projects) is pure; it first checks for a root with no parent, then home.starts_with(root)
// effective() -> DirectoryTrust;  key() -> Option<&TrustKey>
// home_of(&ClientEnv) -> Option<PathBuf>, the canonical HOME
```

## Seams

### Config
- New file: `src/config/trust.rs`.
- `src/config/settings.rs`:
  - add `Setting::ProjectTrust(TrustKey, DirectoryTrust)` and `SettingKey::ProjectTrust`, whose Display is "projects" and which applies on restart
  - add `SavedDefaults.projects`, read leniently: skip non-absolute keys and unknown values
- `src/config/edit.rs`: `assign_in(root, &["projects", key], "trust", value)`, with `projects` as an implicit table.
- `src/config.rs`: the `mod` and `pub use` lines only, since that file is 929 lines.
- `src/agent/agent_loop/active_choice.rs`: a `Change::Applied` arm.

### Sandbox
- `SandboxPolicy::new(.., trust: DirectoryTrust)`.
- The probe's own temp policy passes `Trusted`.
- `ShellSandbox::active_trust()`.
- `shell_tool_definition_with_limits(.., Option<(ActiveMode, DirectoryTrust)>)`:
  - `None`: no sandbox text
  - `Some(Trusted)`: today's text
  - `Some(Untrusted)`: "this folder is untrusted: nothing is writable except a private temp dir (`$TMPDIR`); set `unsandboxed` with a reason for any other write"

### Daemon
`Host::start_root` (`src/daemon/host.rs`) gates Miso's own git on the sandbox's active trust (`ShellSandbox::git_allowed`, read from the sandbox kept on the live root; `Attached::git_timeout` is `None` when git is not allowed, for `git` and `files`). It derives `TrustStanding::of(root, home_of(env), &saved.projects).effective()` and passes it to `probe::shell_sandbox`.

### UI
- **UI Store:** `UiState.trust` (`TrustRequest`), `UiAction::OpenTrust` and `CloseTrust`.
- **Screen:** `PromptKind::Trust`, with priority after an approval and after Config.
- **Component:** `components/trust_prompt.rs` (new), with `Id::Trust`.
- **Startup:**
  - `run/build.rs` opens the prompt when the standing is `Undecided` and the sandbox is `On` or `Prompt`.
  - `StartupSelectionMetadata` gains the root and home.
  - The banner line is for `Untrustable`.
- **Answer:** `AgentStore::set_setting(Setting::ProjectTrust(..))`, then a fresh Session if there are no turns yet.
- **`/trust`:** `src/command/registry.rs`, `src/agent/command/submission.rs` (ClientOnly) and `src/ui/realm/submit.rs`.

### Protocol
- No new message.
- `Setting` and `SavedDefaults.projects` grow additively.
- `MIN_SUPPORTED` stays 0.1.0 (per the T6 decision). Its comment notes that the first release must cover this change.

## Tests (at the edges, per testing.md)

- **Config:** TOML round trips, and a table of `TrustStanding::of` cases: HOME, an ancestor, `/`, a child of HOME, decided, a hand-edited HOME, no HOME, non-UTF-8.
- **Protocol:** a golden for the new `Setting`, and old `ConfigState` still decodes.
- **Policy and backend goldens:** an untrusted policy has no write rules, keeps the secret masks, and produces a valid Seatbelt profile.
- **OS tests:** in an untrusted root, writes to the root, the shared `/tmp` and the Client's `$TMPDIR` fail; reads and `> /dev/null` work; a here-document and a write to the private `$TMPDIR` succeed; two calls share no temp dir; a connect to a localhost listener fails. Miso's own git calls from a root ignore a repo planted in a parent folder (`src/git_command.rs` tests).
- **Host:** none saved means read-only; trusted means today's policy; a hand-edited `trusted` for HOME stays untrusted; a trusted child of HOME is trusted.
- **Agent loop:** `SetSetting(ProjectTrust)` saves and publishes.
- **Component and UiHarness:** open, close, save, the fresh Session on first launch, `/trust`, and the approval taking the band.
