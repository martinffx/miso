//! A fake `claude`: a shell script that records what it was given and acts out one scenario.
//!
//! The scenario comes from `FAKE_MODE` in the environment the child is started with, and the
//! records land in the directory named by `FAKE_DIR`: `argv`, `env`, `cwd`, `first` (the first
//! stdin line), `stdin` (the lines after it), `pid`, `grandchild` and, when a SIGTERM was trapped, `termed`. Only shell built-ins are
//! used before the PATH is looked at, so the PATH given to it must also hold `/usr/bin:/bin`.
// Each test file uses a subset of this helper.
#![allow(dead_code)]

use claude_agent::{ClaudeProcess, Error, StartOptions, SystemPrompt};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

/// What [`Fake::start`] spawns under. No test holds it.
static FREE: Mutex<()> = Mutex::new(());

const SCRIPT: &str = r#"#!/bin/sh
printf '%s\n' "$@" > "$FAKE_DIR/argv"
export -p > "$FAKE_DIR/env"
pwd > "$FAKE_DIR/cwd"
echo $$ > "$FAKE_DIR/pid"
IFS= read -r first
printf '%s\n' "$first" > "$FAKE_DIR/first"
reply() { printf '{"type":"control_response","response":{"subtype":"success","request_id":"init-1","response":{"account":%s,"claude_code_version":"%s"}}}\n' "$1" "$2"; }
PLAN='{"email":"a@b.c","subscriptionType":"Claude Max"}'
case "$FAKE_MODE" in
  hang) exec sleep 30 ;;
  noisy_exit) echo "STDERR-SECRET-TEXT" >&2; exit 3 ;;
  noisy_after) reply "$PLAN" 2.1.350; echo "STDERR-SECRET-TEXT" >&2; exit 4 ;;
  exit) exit 3 ;;
  rejected) printf '{"type":"control_response","response":{"subtype":"error","request_id":"init-1","error":"Invalid settings"}}\n' ;;
  broken_config) printf '{"type":"result","subtype":"error_during_execution","is_error":true,"errors":["Invalid settings"]}\n'; exit 1 ;;
  unknown_flag) echo "error: unknown option '--thinking-display'" >&2; exit 1 ;;
  old) reply "$PLAN" 2.1.100 ;;
  no_version) printf '{"type":"control_response","response":{"subtype":"success","request_id":"init-1","response":{"account":%s}}}\n' "$PLAN" ;;
  no_account) printf '{"type":"control_response","response":{"subtype":"success","request_id":"init-1","response":{}}}\n' ;;
  exit_after) reply "$PLAN" 2.1.350; exit 4 ;;
  logged_out) reply '{"tokenSource":"none","apiProvider":"firstParty"}' 2.1.350 ;;
  mcp_first)
    printf '{"type":"control_request","request_id":"R1","request":{"subtype":"mcp_message","server_name":"x","message":{}}}\n'
    IFS= read -r answer; printf '%s\n' "$answer" > "$FAKE_DIR/answer"
    reply "$PLAN" 2.1.350 ;;
  long)
    reply "$PLAN" 2.1.350
    printf '{"type":"note","pad":"'; head -c 3000000 /dev/zero | tr '\0' 'a'; printf '"}\n' ;;
  flood)
    reply "$PLAN" 2.1.350
    yes '{"type":"note"}' | head -n 200000 ;;
  term_saves)
    sleep 60 &
    echo $! > "$FAKE_DIR/grandchild"
    trap 'echo term > "$FAKE_DIR/termed"; exit 0' TERM
    reply "$PLAN" 2.1.350
    while :; do sleep 0.05; done ;;
  term_ignored)
    sleep 60 &
    echo $! > "$FAKE_DIR/grandchild"
    trap '' TERM
    reply "$PLAN" 2.1.350
    while :; do sleep 0.05; done ;;
  grandchild)
    sleep 60 &
    echo $! > "$FAKE_DIR/grandchild"
    reply "$PLAN" 2.1.350 ;;
  *) reply "$PLAN" 2.1.350 ;;
esac
# `mcp` mode: a user text `emit NAME` makes the fake print the lines of the file NAME in its
# records directory; each control response it gets is announced as a `replied` message whose
# subtype is the request id, so a test can wait on it.
while IFS= read -r line; do
  printf '%s\n' "$line" >> "$FAKE_DIR/stdin"
  case "$FAKE_MODE:$line" in
    mcp:*'"type":"control_response"'*)
      id=$(printf '%s' "$line" | sed -n 's/.*"request_id":"\([^"]*\)".*/\1/p')
      printf '{"type":"replied","subtype":"%s"}\n' "$id" ;;
    mcp:*'"text":"emit '*)
      name=$(printf '%s' "$line" | sed -n 's/.*"text":"emit \([a-z0-9_]*\)".*/\1/p')
      cat "$FAKE_DIR/$name" ;;
    *) printf '{"type":"result","is_error":false}\n' ;;
  esac
done
"#;

/// The directory holding `claude`, written once per test process before any test starts a child
/// (a script still open for writing makes `exec` fail with ETXTBSY).
fn bin_dir() -> &'static Path {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        use std::os::unix::fs::PermissionsExt;
        let dir =
            Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("fake-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("fake dir");
        let path = dir.join("claude");
        std::fs::write(&path, SCRIPT).expect("fake script");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        dir
    })
}

pub struct Fake {
    pub records: tempfile::TempDir,
    pub options: StartOptions,
}

impl Fake {
    pub fn new(mode: &str) -> Self {
        let records = tempfile::tempdir().expect("records");
        let path = format!("{}:/usr/bin:/bin", bin_dir().display());
        let env = [
            ("PATH", path.as_str()),
            ("FAKE_DIR", records.path().to_str().expect("utf8")),
            ("FAKE_MODE", mode),
        ]
        .map(|(k, v)| (OsString::from(k), OsString::from(v)))
        .into();
        let options = StartOptions {
            env,
            directory: records.path().to_path_buf(),
            model: "haiku".into(),
            effort: Some("low".into()),
            mcp_server: "tools".into(),
            tools: Vec::new(),
            system_prompt: SystemPrompt::Append("SYSTEM-PROMPT-TEXT".into()),
            handshake_timeout: Duration::from_secs(30),
            stop_grace: Duration::from_secs(3),
        };
        Self { records, options }
    }

    pub fn with_env(mut self, key: &str, value: &str) -> Self {
        self.options.env.push((key.into(), value.into()));
        self
    }

    pub async fn start(&self) -> Result<ClaudeProcess, Error> {
        ClaudeProcess::start(self.options.clone(), &FREE).await
    }

    /// A record file, empty when the fake has not written it.
    pub fn record(&self, name: &str) -> String {
        std::fs::read_to_string(self.records.path().join(name)).unwrap_or_default()
    }
}

/// Whether the process still runs; a zombie does not.
pub fn alive(pid: &str) -> bool {
    let out = std::process::Command::new("ps")
        .args(["-o", "stat=", "-p", pid])
        .output()
        .expect("ps");
    let stat = String::from_utf8_lossy(&out.stdout);
    !stat.trim().is_empty() && !stat.trim().starts_with('Z')
}

/// Waits (without a clock to wait on) until every pid is gone.
pub async fn gone_within(pids: &[&str], limit: Duration) -> bool {
    let start = std::time::Instant::now();
    while start.elapsed() < limit {
        if pids.iter().all(|pid| !alive(pid)) {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    false
}
