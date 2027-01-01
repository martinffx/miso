//! `Hosted` from the config files to the exit, over a real `Client`: only the model is fake.
//!
//! `stop` sweeps the MCP servers of the whole process for good, and the paths Miso reads come from
//! the environment, so each test runs its body in a process of its own (`alone`).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command as Process;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use miso_client::{
    Client, ClientCall, ClientMessage, Follow, Inbound, OpenParams, OpenStart, Replicas,
    RequestParams, SOCKET_FILE, ServerMessage, test_build_id,
};
use miso_core::config::{Config, ConfigState, ModelNames, OPENROUTER_PROVIDER, ProviderId};
use miso_core::model_catalog::ModelCatalog;
use miso_core::protocol::Action;
use miso_core::types::Session;
use miso_provider_claude::{FakeClaude, says};
use serde_json::{Value, json};
use uuid::Uuid;
use wiremock::{Mock, MockServer, Request, ResponseTemplate, matchers::method};

use super::*;
use crate::test_support::answered;

const ROOT: &str = "MISO_TEST_HOSTED_ROOT";
const PATIENCE: Duration = Duration::from_secs(20);

/// Runs `body` in a new process of this test binary, over a directory that is all of Miso's
/// config, state, cache and runtime directories. Hands the directory back, once that process has
/// exited, to the caller in this one; in the new process it returns `None`.
fn alone(test: &str, body: impl FnOnce(&Path)) -> Option<Home> {
    if let Some(root) = std::env::var_os(ROOT) {
        body(Path::new(&root));
        return None;
    }
    let home = Home(tempfile::tempdir().unwrap());
    let root = home.0.path().canonicalize().unwrap();
    std::fs::create_dir_all(root.join("work")).unwrap();
    // A fresh catalog, so nothing is fetched; the dead proxy makes sure of it.
    std::fs::create_dir_all(root.join("cache/miso")).unwrap();
    std::fs::write(root.join("cache/miso/models-dev.json"), "{}").unwrap();
    let output = Process::new(std::env::current_exe().unwrap())
        .args(["--exact", &format!("hosted::tests::{test}"), "--nocapture"])
        .env(ROOT, &root)
        .env("HOME", &root)
        .env("XDG_RUNTIME_DIR", root.join("run"))
        .env("XDG_STATE_HOME", root.join("state"))
        .env("XDG_CONFIG_HOME", root.join("config"))
        .env("XDG_CACHE_HOME", root.join("cache"))
        .env("HTTPS_PROXY", "http://127.0.0.1:1")
        .env("NO_PROXY", "127.0.0.1")
        .env_remove("OPENROUTER_API_KEY")
        .env_remove("MISO_MODEL")
        .output()
        .unwrap();
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    assert!(
        output.status.success(),
        "{}{}",
        text(&output.stdout),
        text(&output.stderr)
    );
    Some(home)
}

/// The directory of one test. Kills what a failed one left running.
struct Home(tempfile::TempDir);

const PID_FILES: [&str; 4] = ["shell.pid", "sleep.pid", "server.pid", "helper.pid"];

impl Home {
    fn assert_all_gone(&self) {
        for file in PID_FILES {
            let pid = pid(&self.0.path().join(file)).unwrap_or_else(|| panic!("no {file}"));
            eventually(&format!("{file} is gone"), || !alive(pid));
        }
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        for pid in PID_FILES.map(|file| pid(&self.0.path().join(file))) {
            if let Some(pid) = pid.filter(|pid| alive(*pid)) {
                // SAFETY: takes two integers and touches no memory.
                unsafe { libc::kill(pid, libc::SIGKILL) };
            }
        }
    }
}

fn pid(file: &Path) -> Option<i32> {
    std::fs::read_to_string(file).ok()?.trim().parse().ok()
}

fn alive(pid: i32) -> bool {
    // SAFETY: signal 0 only checks that the process exists.
    unsafe { libc::kill(pid, 0) == 0 }
}

fn eventually(what: &str, pred: impl Fn() -> bool) {
    let started = Instant::now();
    while !pred() {
        assert!(
            started.elapsed() < PATIENCE,
            "timed out waiting until {what}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// A model on a runtime of its own, counting the calls it gets.
struct Model {
    server: MockServer,
    calls: std::sync::Arc<AtomicUsize>,
    _runtime: Runtime,
}

impl Model {
    fn answering(answer: impl Fn() -> ResponseTemplate + Send + Sync + 'static) -> Self {
        let runtime = Runtime::new().unwrap();
        let calls = std::sync::Arc::new(AtomicUsize::new(0));
        let counted = calls.clone();
        let server = runtime.block_on(async {
            let server = MockServer::start().await;
            Mock::given(method("POST"))
                .respond_with(move |_: &Request| {
                    counted.fetch_add(1, Ordering::SeqCst);
                    answer()
                })
                .mount(&server)
                .await;
            server
        });
        Self {
            server,
            calls,
            _runtime: runtime,
        }
    }

    /// One that says "hello".
    fn polite() -> Self {
        Self::answering(|| {
            stream(&[
                json!({"type": "response.output_text.delta", "delta": "hello"}),
                json!({"type": "response.completed"}),
            ])
        })
    }

    /// One that does not answer while a test runs.
    fn silent() -> Self {
        Self::answering(|| stream(&[]).set_delay(Duration::from_secs(300)))
    }

    /// One that runs `sh hold.sh`.
    fn running_a_shell() -> Self {
        Self::answering(|| {
            let arguments = json!({"command": "sh hold.sh", "timeout_ms": 300_000}).to_string();
            stream(&[
                json!({"type": "response.output_item.added", "item": {
                    "type": "function_call", "id": "call", "call_id": "call", "name": "shell"}}),
                json!({"type": "response.output_item.done", "item": {
                    "type": "function_call", "id": "call", "arguments": arguments}}),
                json!({"type": "response.completed"}),
            ])
        })
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

fn stream(events: &[Value]) -> ResponseTemplate {
    let body: String = events
        .iter()
        .map(|event| format!("data: {event}\n\n"))
        .collect();
    ResponseTemplate::new(200)
        .insert_header("content-type", "text/event-stream")
        .set_body_string(body)
}

/// Starts Miso as the binary does, on a `miso.toml` that sends its calls to `model`.
fn start(root: &Path, model: &Model, more: &str) -> (UnixStream, Hosted) {
    start_on("openrouter/test/model", root, model, more)
}

fn start_on(model_id: &str, root: &Path, model: &Model, more: &str) -> (UnixStream, Hosted) {
    let config_path = root.join("config/miso/miso.toml");
    std::fs::create_dir_all(config_path.parent().unwrap()).unwrap();
    std::fs::write(
        &config_path,
        format!("model = \"{model_id}\"\n[sandbox]\nmode = \"off\"\n{more}"),
    )
    .unwrap();
    let auth_path = root.join("auth.json");
    miso_provider_http::store_openrouter_api_key(&auth_path, "sk-or-test".into()).unwrap();
    let mut loaded = Config::load_with_state_from(&config_path, &ModelNames::default()).unwrap();
    // `miso.toml` takes only https URLs.
    loaded.config.providers.override_built_in_url(
        ProviderId::new(OPENROUTER_PROVIDER).unwrap(),
        model.server.uri(),
    );
    Hosted::start(DaemonInputs {
        prompt_modes: loaded
            .config
            .load_prompt_mode_registry(&config_path)
            .unwrap(),
        auth_path,
        config_state: ConfigState::new(loaded.saved, loaded.env_locks, &config_path),
        config_path,
        model_names: ModelNames::default(),
        models: ModelCatalog::with_providers(loaded.config.providers.clone()),
        config: loaded.config,
        version: test_build_id(),
        exe: "miso".into(),
        reload_log_filter: |_| {},
    })
    .unwrap()
}

/// A Client on the hosted Server, with the Session it opened.
struct Seat {
    client: Client,
    follow: Follow,
    id: Uuid,
}

impl Seat {
    fn open(stream: UnixStream, root: &Path, start: OpenStart) -> Self {
        let env = [("SHELL", "/bin/sh"), ("PATH", "/usr/bin:/bin")];
        let env = env.map(|(name, value)| (name.into(), value.into())).into();
        Self::open_with(stream, root, start, env)
    }

    fn open_with(
        stream: UnixStream,
        root: &Path,
        start: OpenStart,
        env: BTreeMap<String, String>,
    ) -> Self {
        let open = OpenParams {
            start,
            cwd: root.join("work"),
            env,
        };
        let seated = Client::open_session_on_stream(stream, &test_build_id(), &open).unwrap();
        Self {
            client: seated.client,
            id: seated.opened.session_id,
            follow: Follow::new(Replicas::new(*seated.snapshot)),
        }
    }

    fn submit(&mut self, text: &str) {
        let action = Action::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: text.into(),
        };
        self.client
            .send(&ClientMessage {
                id: Uuid::new_v4(),
                call: ClientCall::Request(RequestParams {
                    session_id: self.id,
                    action,
                }),
            })
            .unwrap();
    }

    fn session(&self) -> &Session {
        self.follow.replicas().root()
    }

    fn until_answered(&mut self) {
        self.until(|session| answered(session, "hello"));
    }

    fn until(&mut self, done: impl Fn(&Session) -> bool) {
        let started = Instant::now();
        while !done(self.session()) {
            assert!(started.elapsed() < PATIENCE, "{:#?}", self.session());
            for inbound in self.client.drain().collect::<Vec<_>>() {
                match inbound {
                    Inbound::Message(ServerMessage::SessionUpdate { session_id, update }) => {
                        assert!(self.follow.apply(session_id, update).is_ok());
                    }
                    Inbound::Message(ServerMessage::Result { .. }) => {}
                    other => panic!("{other:?}"),
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

fn files_under(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        if entry.file_type().unwrap().is_dir() {
            found.extend(files_under(&entry.path()));
        } else {
            found.push(entry.path());
        }
    }
    found
}

#[test]
fn a_prompt_is_answered_and_its_session_reopens_with_no_lock_or_socket() {
    let home = alone(
        "a_prompt_is_answered_and_its_session_reopens_with_no_lock_or_socket",
        |root| {
            let model = Model::polite();
            let (stream, hosted) = start(root, &model, "");
            let mut seat = Seat::open(stream, root, OpenStart::New);
            seat.submit("hi");
            seat.until_answered();
            assert_no_lock_or_socket(root);
            assert_eq!(hosted.stop(SAVE_WAIT), Ok(()));

            let (stream, hosted) = start(root, &model, "");
            let reopened = Seat::open(stream, root, OpenStart::Resume { id: seat.id });
            assert!(answered(reopened.session(), "hello"));
            assert_eq!(hosted.stop(SAVE_WAIT), Ok(()));
            assert_eq!(model.calls(), 1);
        },
    );
    if let Some(home) = home {
        assert_no_lock_or_socket(home.0.path());
    }
}

fn assert_no_lock_or_socket(root: &Path) {
    let files = files_under(root);
    let daemons =
        |file: &&PathBuf| file.ends_with(SOCKET_FILE) || file.ends_with(crate::process::LOCK_FILE);
    assert_eq!(files.iter().find(daemons), None);
}

/// A stdio MCP server that outlives a SIGTERM and the end of its input, and has a helper.
const SERVER: &str = r#"
trap '' TERM HUP
sleep 300 >/dev/null 2>&1 &
echo $! > "$DIR/helper.pid"
echo $$ > "$DIR/server.pid"
while IFS= read -r line; do
  id=${line#*'"id":'}; id=${id%%[,\}]*}
  case "$line" in
    *'"method":"initialize"'*)
      ver=${line#*'"protocolVersion":"'}; ver=${ver%%\"*}
      result="{\"protocolVersion\":\"$ver\",\"capabilities\":{\"tools\":{}},\"serverInfo\":{\"name\":\"fake\",\"version\":\"1\"}}" ;;
    *'"method":"tools/list"'*) result='{"tools":[]}'; echo listed > "$DIR/listed" ;;
    *) continue ;;
  esac
  printf '{"jsonrpc":"2.0","id":%s,"result":%s}\n' "$id" "$result"
done
sleep 300
"#;

/// Miso with an MCP server connected and a shell command running.
fn busy(root: &Path) -> (Model, Hosted, Seat) {
    let dir = root.display();
    std::fs::write(root.join("server.sh"), SERVER).unwrap();
    std::fs::write(
        root.join("work/hold.sh"),
        format!("sleep 300 &\necho $! > '{dir}/sleep.pid'\necho $$ > '{dir}/shell.pid'\nwait\n"),
    )
    .unwrap();
    let model = Model::running_a_shell();
    let (stream, hosted) = start(
        root,
        &model,
        &format!(
            r#"
[permissions]
shell = ["sh *"]
[mcp.servers.fake]
command = "/bin/sh"
args = ["{dir}/server.sh"]
env = {{ DIR = "{dir}", PATH = "/usr/bin:/bin" }}
"#
        ),
    );
    let mut seat = Seat::open(stream, root, OpenStart::New);
    seat.submit("run it");
    eventually("the server and the command run", || {
        root.join("listed").exists()
            && PID_FILES
                .iter()
                .all(|file| pid(&root.join(file)).is_some_and(alive))
    });
    (model, hosted, seat)
}

/// Exits with an MCP server connected and a shell command running.
fn exits_while_busy(root: &Path, wait: Duration, stopped: Result<(), NotSaved>) {
    let (_model, hosted, _seat) = busy(root);
    assert_eq!(hosted.stop(wait), stopped);
    // As the binary may: no destructor or thread gets to finish the job.
    std::process::exit(0);
}

#[test]
fn a_normal_exit_ends_mcp_servers_and_shell_commands() {
    let home = alone(
        "a_normal_exit_ends_mcp_servers_and_shell_commands",
        |root| {
            exits_while_busy(root, SAVE_WAIT, Ok(()));
        },
    );
    home.unwrap().assert_all_gone();
}

/// No wait at all, so the root never gets to end them itself.
#[test]
fn a_fast_exit_ends_them_too_and_reports_that_the_wait_ran_out() {
    let home = alone(
        "a_fast_exit_ends_them_too_and_reports_that_the_wait_ran_out",
        |root| exits_while_busy(root, Duration::ZERO, Err(NotSaved)),
    );
    home.unwrap().assert_all_gone();
}

/// As the Daemon's stop on a signal: its runtime still runs when the commands are killed, so the
/// root sees them end.
#[test]
fn a_cut_off_records_nothing_of_the_commands_it_ends() {
    let home = alone(
        "a_cut_off_records_nothing_of_the_commands_it_ends",
        |root| {
            let (_model, hosted, seat) = busy(root);
            // Its roots block for ever once the logs are closed, so dropping it would too.
            std::mem::forget(hosted);
            let id = seat.id.to_string();
            let log = || {
                files_under(root)
                    .iter()
                    .filter(|file| file.to_string_lossy().contains(&id))
                    .map(|file| std::fs::read_to_string(file).unwrap())
                    .collect::<String>()
            };
            eventually("the running call is saved", || log().contains("Running"));
            let before = log();

            cut_off();

            let shell = pid(&root.join("shell.pid")).unwrap();
            eventually("the command is gone", || !alive(shell));
            // Long enough for the root to record it, were it to.
            std::thread::sleep(Duration::from_millis(500));
            assert_eq!(log(), before);
            std::process::exit(0);
        },
    );
    home.unwrap().assert_all_gone();
}

/// The Session Log the root opens fails its first write and stays unusable, so nothing of the
/// Session reaches the disk and `stop` reports it rather than an empty successful flush.
///
/// The writer is held until the answer has reached the Client: a failed write would otherwise
/// poison the log before the turn's last lines could be committed, and the Client would never
/// see the answer at all.
#[test]
fn a_stop_whose_session_never_got_saved_reports_that_it_was_not_saved() {
    alone(
        "a_stop_whose_session_never_got_saved_reports_that_it_was_not_saved",
        |root| {
            let model = Model::polite();
            // The root's log, which the Server opens on its own, fails every write from here on.
            let faults = miso_session::writer_faults_for_next_opened_log_under(root);
            faults.fail_write_after(0);
            let (stream, hosted) = start(root, &model, "");
            // Declared after `hosted`, so a panic drops this before the runtime joins the writer.
            let held = faults.pause();
            let mut seat = Seat::open(stream, root, OpenStart::New);
            seat.submit("hi");
            seat.until_answered();
            drop(held);

            assert_eq!(hosted.stop(SAVE_WAIT), Err(NotSaved));
            assert!(
                files_under(root)
                    .iter()
                    .all(|file| !std::fs::read_to_string(file)
                        .is_ok_and(|text| text.contains("hello"))),
                "the answer never reached the disk"
            );
        },
    );
}

/// The first write lands and the final one fails: the answer is in the Session, not on the disk,
/// and `stop` reports it. The writer is held until the answer has reached the Client, as above.
#[test]
fn a_stop_whose_final_write_failed_after_an_earlier_save_reports_it() {
    alone(
        "a_stop_whose_final_write_failed_after_an_earlier_save_reports_it",
        |root| {
            let model = Model::polite();
            // The user's turn is written; the answer's write is the one that fails.
            let faults = miso_session::writer_faults_for_next_opened_log_under(root);
            faults.fail_write_after(1);
            let (stream, hosted) = start(root, &model, "");
            // Declared after `hosted`, so a panic drops this before the runtime joins the writer.
            let held = faults.pause();
            let mut seat = Seat::open(stream, root, OpenStart::New);
            seat.submit("hi");
            seat.until_answered();
            drop(held);

            assert_eq!(hosted.stop(SAVE_WAIT), Err(NotSaved));
            let logs: Vec<String> = files_under(root)
                .iter()
                .filter_map(|file| std::fs::read_to_string(file).ok())
                .filter(|text| text.contains("\"seq\""))
                .collect();
            assert!(
                logs.iter().any(|log| log.contains("hi")),
                "the earlier write reached the disk: {logs:?}"
            );
            assert!(
                logs.iter().all(|log| !log.contains("hello")),
                "the answer did not: {logs:?}"
            );
        },
    );
}

/// A Session with nothing to save has no log, and `stop` does not call that a failed save.
#[test]
fn a_stop_with_nothing_to_save_succeeds() {
    alone("a_stop_with_nothing_to_save_succeeds", |root| {
        let model = Model::polite();
        let (stream, hosted) = start(root, &model, "");
        let _seat = Seat::open(stream, root, OpenStart::New);

        assert_eq!(hosted.stop(SAVE_WAIT), Ok(()));
    });
}

/// Resumes `id` and returns why it was refused.
fn refusal(stream: UnixStream, root: &Path, id: Uuid) -> String {
    let open = OpenParams {
        start: OpenStart::Resume { id },
        cwd: root.join("work"),
        env: Default::default(),
    };
    match Client::open_session_on_stream(stream, &test_build_id(), &open) {
        Ok(_) => panic!("the Session was opened"),
        Err(error) => error.to_string(),
    }
}

/// Its pipes stay open here, so only a signal can end it.
#[test]
fn a_cut_off_ends_a_claude_that_is_answering() {
    alone("a_cut_off_ends_a_claude_that_is_answering", |root| {
        let claude = FakeClaude::new();
        let mut begun = says("half");
        begun.truncate(3);
        claude.reply(begun);
        let model = Model::silent();
        let (stream, hosted) = start_on("claude-agent/haiku", root, &model, "");
        std::mem::forget(hosted);
        let env = claude.env(&[("SHELL", "/bin/sh")]).utf8_vars();
        let mut seat = Seat::open_with(stream, root, OpenStart::New, env);
        seat.submit("hi");
        seat.until(|session| {
            session.turns().iter().any(|turn| {
                turn.as_assistant()
                    .is_some_and(|turn| turn.response_text().contains("half"))
            })
        });

        cut_off();

        Runtime::new().unwrap().block_on(claude.starts()[0].gone());
    });
}

#[test]
fn a_session_with_work_to_continue_is_refused_and_left_as_it_was() {
    alone(
        "a_session_with_work_to_continue_is_refused_and_left_as_it_was",
        |root| {
            let model = Model::silent();
            let (stream, hosted) = start(root, &model, "");
            let mut seat = Seat::open(stream, root, OpenStart::New);
            seat.submit("hi");
            eventually("the first call", || model.calls() == 1);
            let id = seat.id;
            let log = || {
                let name = id.to_string();
                files_under(root)
                    .into_iter()
                    .find(|file| file.to_string_lossy().contains(&name))
            };
            eventually("the call is logged", || {
                log().is_some_and(|log| {
                    std::fs::read_to_string(log).is_ok_and(|text| text.contains("Submitting"))
                })
            });
            let log = log().unwrap();
            let cut_off = std::fs::read(&log).unwrap();
            // A stop before the first event leaves the prompt queued.
            assert_eq!(hosted.stop(SAVE_WAIT), Ok(()));
            let queued = std::fs::read(&log).unwrap();

            for left in [queued, cut_off] {
                std::fs::write(&log, &left).unwrap();
                let (stream, hosted) = start(root, &model, "");

                let refused = refusal(stream, root, id);

                assert!(
                    refused.ends_with(&format!("\nmiso --resume {id}")),
                    "{refused}"
                );
                assert_eq!(hosted.stop(SAVE_WAIT), Ok(()));
                assert_eq!(std::fs::read(&log).unwrap(), left);
                assert_eq!(model.calls(), 1);
            }
        },
    );
}
