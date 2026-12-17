//! Connections against an `sh` script that speaks just enough MCP and echoes request ids.

use super::*;
use crate::agent::mcp_permissions::ServerName;
use crate::config::McpTimeouts;
use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tempfile::TempDir;
use tracing_subscriber::Layer as _;
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::layer::SubscriberExt as _;

const SERVER_SCRIPT: &str = r#"
reply() { printf '{"jsonrpc":"2.0","id":%s,"result":%s}\n' "$1" "$2"; }
if [ "$FAKE_MODE" = silent ]; then exec sleep 3; fi
if [ "$FAKE_MODE" = exit ]; then exit 0; fi
while IFS= read -r line; do
  id=${line#*'"id":'}; id=${id%%[,\}]*}
  case "$line" in
    *'"method":"initialize"'*)
      if [ "$FAKE_MODE" = garbage ]; then echo "{\"bad\":\"$FAKE_SECRET\"}"; continue; fi
      if [ -n "$FAKE_NOISE" ]; then
        head -c 300000 /dev/zero | tr '\0' x >&2; echo >&2; echo "ready" >&2
      fi
      ver=${line#*'"protocolVersion":"'}; ver=${ver%%\"*}
      reply "$id" "{\"protocolVersion\":\"$ver\",\"capabilities\":{\"tools\":{}},\"serverInfo\":{\"name\":\"fake\",\"version\":\"1\"}}" ;;
    *'"method":"tools/list"'*)
      if [ "$FAKE_MODE" = loop ]; then
        reply "$id" '{"tools":[],"nextCursor":"again"}'
      else
        case "$line" in
          *'"cursor":"two"'*) reply "$id" '{"tools":[{"name":"beta","inputSchema":{"type":"object"}}]}' ;;
          *) reply "$id" '{"tools":[{"name":"alpha","description":"Says hello","inputSchema":{"type":"object","properties":{"who":{"type":"string"}}},"annotations":{"readOnlyHint":true}}],"nextCursor":"two"}' ;;
        esac
      fi ;;
    *'"method":"tools/call"'*)
      case "$line" in
        *'"name":"alpha"'*) reply "$id" '{"content":[{"type":"text","text":"hello"}],"structuredContent":{"n":1}}' ;;
        *'"name":"image"'*) reply "$id" '{"content":[{"type":"text","text":"see"},{"type":"image","data":"AAAA","mimeType":"image/png"}],"isError":true}' ;;
        *'"name":"env"'*) dump=$(env | sort | tr '\n' ' '); reply "$id" "{\"content\":[{\"type\":\"text\",\"text\":\"$dump\"}]}" ;;
        *'"name":"pwd"'*) reply "$id" "{\"content\":[{\"type\":\"text\",\"text\":\"$(pwd -P)\"}]}" ;;
        *'"name":"reject"'*) printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32602,"message":"no"}}\n' "$id" ;;
        *'"name":"slow"'*) echo "called $id" >> "$FAKE_LOG" ;;
        *'"name":"late"'*) echo "called $id" >> "$FAKE_LOG"; ( sleep 0.4; reply "$id" '{"content":[{"type":"text","text":"late"}]}' ) & ;;
        *'"name":"die"'*) exit 0 ;;
      esac ;;
    *'"method":"notifications/cancelled"'*) echo "$line" >> "$FAKE_LOG" ;;
  esac
done
"#;

const SECRET: &str = "s3cr3t-value-7f3a";

struct Fixture {
    dir: TempDir,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("server.sh"), SERVER_SCRIPT).unwrap();
        Self { dir }
    }

    fn root(&self) -> PathBuf {
        self.dir.path().canonicalize().unwrap()
    }

    fn log(&self) -> PathBuf {
        self.root().join("fake.log")
    }

    /// The script run by `sh`, with `vars` as the definition's `env`.
    fn server(&self, vars: &[(&str, &str)], startup_ms: u64, tool_ms: u64) -> ResolvedMcpServer {
        let mut env = vec![("FAKE_LOG".to_owned(), self.log().display().to_string())];
        env.extend(vars.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())));
        ResolvedMcpServer {
            name: ServerName::try_from("fake".to_owned()).unwrap(),
            transport: ResolvedTransport::Stdio {
                command: "/bin/sh".into(),
                args: vec![self.root().join("server.sh").display().to_string()],
                env,
            },
            tools: None,
            timeouts: McpTimeouts {
                startup: Duration::from_millis(startup_ms),
                tool: Duration::from_millis(tool_ms),
            },
        }
    }

    async fn connect(&self, vars: &[(&str, &str)]) -> McpConnection {
        McpConnection::connect(
            &self.server(vars, 20_000, 20_000),
            &self.root(),
            &client_env(),
        )
        .await
        .unwrap()
    }

    /// Waits until the script's log holds a line with `needle`.
    async fn log_line(&self, needle: &str) -> String {
        for _ in 0..500 {
            let text = std::fs::read_to_string(self.log()).unwrap_or_default();
            if let Some(line) = text.lines().find(|line| line.contains(needle)) {
                return line.to_owned();
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("the server never logged {needle}");
    }
}

fn client_env() -> ClientEnv {
    ClientEnv::from_vars([
        ("HOME", "/home/user"),
        ("PATH", "/usr/bin:/bin"),
        ("LANG", "C"),
        ("UNLISTED", "no"),
        ("API_TOKEN", SECRET),
    ])
}

fn no_args() -> Map<String, Value> {
    Map::new()
}

fn text_of(result: &CallResult) -> String {
    match &result.content[..] {
        [McpContent::Text(text)] => text.clone(),
        other => panic!("expected one text block, got {other:?}"),
    }
}

#[tokio::test]
async fn it_lists_two_pages_of_tools_and_calls_one() {
    let fixture = Fixture::new();
    let connection = fixture.connect(&[]).await;

    let names: Vec<_> = connection.tools().iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, ["alpha", "beta"]);
    let alpha = &connection.tools()[0];
    assert_eq!(alpha.description.as_deref(), Some("Says hello"));
    assert!(alpha.read_only);
    assert_eq!(alpha.input_schema["properties"]["who"]["type"], "string");
    let beta = &connection.tools()[1];
    assert!(!beta.read_only);
    assert_eq!(beta.description, None);

    let result = connection
        .call("alpha", no_args(), &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(text_of(&result), "hello");
    assert_eq!(result.structured, Some(serde_json::json!({"n": 1})));
    assert!(!result.is_error);
}

#[tokio::test]
async fn it_maps_binary_content_and_the_error_flag() {
    let fixture = Fixture::new();
    let connection = fixture.connect(&[]).await;

    let result = connection
        .call("image", no_args(), &CancellationToken::new())
        .await
        .unwrap();

    assert!(result.is_error);
    assert_eq!(
        result.content,
        [
            McpContent::Text("see".into()),
            McpContent::Binary {
                kind: BinaryKind::Image,
                mime_type: Some("image/png".into())
            }
        ]
    );
}

#[tokio::test]
async fn a_rejected_call_is_a_fixed_failure() {
    let fixture = Fixture::new();
    let connection = fixture.connect(&[]).await;

    let failure = connection
        .call("reject", no_args(), &CancellationToken::new())
        .await
        .unwrap_err();

    assert_eq!(failure, CallFailure::Rejected);
}

#[tokio::test]
async fn startup_times_out_when_the_server_never_answers() {
    let fixture = Fixture::new();
    let server = fixture.server(&[("FAKE_MODE", "silent")], 300, 20_000);

    let failure = McpConnection::connect(&server, &fixture.root(), &client_env())
        .await
        .unwrap_err();

    assert_eq!(failure, McpFailure::StartupTimedOut);
}

#[tokio::test]
async fn a_cursor_that_never_ends_stops_at_the_startup_timeout() {
    let fixture = Fixture::new();
    let server = fixture.server(&[("FAKE_MODE", "loop")], 1_000, 20_000);

    let failure = McpConnection::connect(&server, &fixture.root(), &client_env())
        .await
        .unwrap_err();

    assert_eq!(failure, McpFailure::StartupTimedOut);
}

#[tokio::test]
async fn a_command_that_cannot_run_did_not_start() {
    let fixture = Fixture::new();
    let mut server = fixture.server(&[], 20_000, 20_000);
    server.transport = ResolvedTransport::Stdio {
        command: "/nonexistent/miso-test-server".into(),
        args: vec![],
        env: vec![],
    };

    let failure = McpConnection::connect(&server, &fixture.root(), &client_env())
        .await
        .unwrap_err();

    assert_eq!(failure, McpFailure::NotStarted);
}

#[tokio::test]
async fn a_server_that_exits_at_once_fails_the_handshake() {
    let fixture = Fixture::new();
    let server = fixture.server(&[("FAKE_MODE", "exit")], 20_000, 20_000);

    let failure = McpConnection::connect(&server, &fixture.root(), &client_env())
        .await
        .unwrap_err();

    assert_eq!(failure, McpFailure::HandshakeFailed);
}

#[tokio::test]
async fn a_call_that_outlasts_the_tool_timeout_sends_the_cancel_notification() {
    let fixture = Fixture::new();
    let server = fixture.server(&[], 20_000, 300);
    let connection = McpConnection::connect(&server, &fixture.root(), &client_env())
        .await
        .unwrap();

    let failure = connection
        .call("slow", no_args(), &CancellationToken::new())
        .await
        .unwrap_err();

    assert_eq!(failure, CallFailure::TimedOut);
    assert_cancelled_the_call(&fixture).await;
}

#[tokio::test]
async fn a_cancelled_call_sends_the_cancel_notification() {
    let fixture = Fixture::new();
    let connection = fixture.connect(&[]).await;
    let cancel = CancellationToken::new();
    let canceller = cancel.clone();
    let cancelling = async {
        fixture.log_line("called").await;
        canceller.cancel();
    };

    let (failure, ()) = tokio::join!(connection.call("slow", no_args(), &cancel), cancelling);

    assert_eq!(failure.unwrap_err(), CallFailure::Cancelled);
    assert_cancelled_the_call(&fixture).await;
}

/// The server logged the id of the call it was waiting on, then a cancelled notification for it.
async fn assert_cancelled_the_call(fixture: &Fixture) {
    let called = fixture.log_line("called").await;
    let id = called.trim_start_matches("called ");
    let cancelled = fixture.log_line("notifications/cancelled").await;
    assert!(
        cancelled.contains(&format!("\"requestId\":{id}")),
        "{cancelled} does not name request {id}"
    );
}

#[tokio::test]
async fn a_late_answer_to_an_abandoned_call_is_not_used() {
    let fixture = Fixture::new();
    let connection = fixture.connect(&[]).await;
    let cancel = CancellationToken::new();
    let canceller = cancel.clone();
    let cancelling = async {
        fixture.log_line("called").await;
        canceller.cancel();
    };
    let (failure, ()) = tokio::join!(connection.call("late", no_args(), &cancel), cancelling);
    assert_eq!(failure.unwrap_err(), CallFailure::Cancelled);

    // The server answers the abandoned call 0.4 s after it got it.
    tokio::time::sleep(Duration::from_millis(700)).await;
    let result = connection
        .call("alpha", no_args(), &CancellationToken::new())
        .await
        .unwrap();

    assert_eq!(text_of(&result), "hello");
}

#[tokio::test]
async fn later_calls_fail_as_unavailable_once_the_server_has_died() {
    let fixture = Fixture::new();
    let connection = fixture.connect(&[]).await;

    let first = connection
        .call("die", no_args(), &CancellationToken::new())
        .await;
    let later = connection
        .call("alpha", no_args(), &CancellationToken::new())
        .await;

    assert_eq!(first.unwrap_err(), CallFailure::Unavailable);
    assert_eq!(later.unwrap_err(), CallFailure::Unavailable);
}

#[tokio::test]
async fn the_server_sees_only_the_listed_variables_and_its_own() {
    let fixture = Fixture::new();
    let connection = fixture.connect(&[("DEFINED", "1")]).await;

    let result = connection
        .call("env", no_args(), &CancellationToken::new())
        .await
        .unwrap();

    let text = text_of(&result);
    let mut names: Vec<_> = text
        .split_whitespace()
        .filter_map(|entry| entry.split_once('=').map(|(name, _)| name))
        // Set by the shell itself.
        .filter(|name| !["PWD", "OLDPWD", "SHLVL", "_"].contains(name))
        .collect();
    names.sort_unstable();
    assert_eq!(names, ["DEFINED", "FAKE_LOG", "HOME", "LANG", "PATH"]);
    assert!(text.contains("HOME=/home/user"));
    assert!(!text.contains(SECRET));
}

#[tokio::test]
async fn the_server_runs_in_the_workspace_root() {
    let fixture = Fixture::new();
    let connection = fixture.connect(&[]).await;

    let result = connection
        .call("pwd", no_args(), &CancellationToken::new())
        .await
        .unwrap();

    assert_eq!(text_of(&result), fixture.root().display().to_string());
}

#[tokio::test]
async fn the_command_is_looked_up_on_the_client_path() {
    let fixture = Fixture::new();
    let bin = fixture.root().join("bin");
    std::fs::create_dir(&bin).unwrap();
    std::os::unix::fs::symlink("/bin/sh", bin.join("miso-test-sh")).unwrap();
    let mut server = fixture.server(&[], 20_000, 20_000);
    let ResolvedTransport::Stdio { command, .. } = &mut server.transport else {
        unreachable!()
    };
    *command = "miso-test-sh".into();
    let env = ClientEnv::from_vars([("PATH", format!("{}:/usr/bin:/bin", bin.display()))]);

    let connection = McpConnection::connect(&server, &fixture.root(), &env)
        .await
        .unwrap();

    assert_eq!(connection.tools().len(), 2);
}

#[derive(Clone, Default)]
struct LogBuffer(Arc<Mutex<Vec<u8>>>);

impl LogBuffer {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
    }
}

impl io::Write for LogBuffer {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for LogBuffer {
    type Writer = LogBuffer;
    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

/// Logs at the most verbose level, as `init_tracing` does when a user asks for `trace`, through
/// the filter `init_tracing` uses on its output layer.
fn trace_logs(buffer: &LogBuffer) -> tracing::subscriber::DefaultGuard {
    let output = tracing_subscriber::fmt::layer()
        .with_writer(buffer.clone())
        .with_ansi(false)
        .with_filter(without_library_logs());
    let subscriber = tracing_subscriber::registry()
        .with(tracing_subscriber::EnvFilter::new("trace"))
        .with(output);
    tracing::subscriber::set_default(subscriber)
}

#[tokio::test]
async fn stderr_lines_are_logged_with_the_server_name_and_a_long_line_is_cut() {
    let fixture = Fixture::new();
    let buffer = LogBuffer::default();
    let _guard = trace_logs(&buffer);

    // The server writes 300 KB to stderr before its first answer, so it only answers if
    // something reads the pipe.
    let connection = fixture.connect(&[("FAKE_NOISE", "1")]).await;
    for _ in 0..100 {
        if buffer.text().contains("mcp stderr: ready") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    drop(connection);

    let logs = buffer.text();
    let ready = logs
        .lines()
        .find(|line| line.contains("mcp stderr: ready"))
        .expect("the short line is logged");
    assert!(ready.contains("server=fake"), "{ready}");
    let noisy = logs
        .lines()
        .find(|line| line.contains("xxxx"))
        .expect("the long line is logged");
    assert!(noisy.contains("[line cut]"));
    assert!(noisy.len() < 5_000, "the line was {} bytes", noisy.len());
}

#[tokio::test]
async fn rmcp_log_events_are_never_written() {
    let fixture = Fixture::new();

    // With no filter the same run does write them, so the check below can fail.
    let unfiltered = LogBuffer::default();
    let guard = tracing::subscriber::set_default(
        tracing_subscriber::fmt()
            .with_writer(unfiltered.clone())
            .with_max_level(tracing::Level::TRACE)
            .finish(),
    );
    drop(fixture.connect(&[]).await);
    tokio::time::sleep(Duration::from_millis(200)).await;
    drop(guard);
    assert!(
        unfiltered.text().contains("rmcp::"),
        "{}",
        unfiltered.text()
    );

    let filtered = LogBuffer::default();
    let _guard = trace_logs(&filtered);
    drop(fixture.connect(&[]).await);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!filtered.text().contains("rmcp"), "{}", filtered.text());
}

#[tokio::test]
async fn a_secret_in_args_or_env_is_in_no_reason_and_no_log_line() {
    let fixture = Fixture::new();
    let buffer = LogBuffer::default();
    let _guard = trace_logs(&buffer);
    let mut reasons = Vec::new();

    // One that cannot start, one that answers the handshake with garbage that holds the secret.
    let mut missing = fixture.server(&[("TOKEN", SECRET)], 20_000, 20_000);
    missing.transport = ResolvedTransport::Stdio {
        command: format!("/nonexistent/{SECRET}"),
        args: vec![format!("--token={SECRET}")],
        env: vec![("TOKEN".into(), SECRET.into())],
    };
    let garbage = fixture.server(
        &[("FAKE_MODE", "garbage"), ("FAKE_SECRET", SECRET)],
        2_000,
        1,
    );
    for server in [missing, garbage] {
        let failure = McpConnection::connect(&server, &fixture.root(), &client_env())
            .await
            .unwrap_err();
        reasons.push(format!("{failure} {failure:?}"));
        reasons.push(format!("{server:?}"));
    }
    tokio::time::sleep(Duration::from_millis(200)).await;

    for text in reasons.iter().chain([&buffer.text()]) {
        assert!(!text.contains(SECRET), "{text}");
    }
}

#[test]
fn each_failure_reads_the_same_whatever_went_wrong() {
    let startup = [
        McpFailure::NotStarted,
        McpFailure::StartupTimedOut,
        McpFailure::HandshakeFailed,
        McpFailure::ToolListFailed,
    ];
    let texts: Vec<_> = startup.iter().map(ToString::to_string).collect();
    assert_eq!(
        texts,
        [
            "could not be started",
            "did not finish starting in time",
            "did not complete the MCP handshake",
            "could not list its tools"
        ]
    );
}
