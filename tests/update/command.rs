//! `miso update` on the real binary: a copy of `miso` 0.2.0 and a fake release server.

use super::restart::{Published, answer};
use super::*;
use miso_client::{HelloResult, RpcError, ServerMessage, ServerResult};
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixListener;

const UPDATED: &str = "Updated miso 0.2.0 to 0.3.0\n";

/// Runs `command` as `miso update`: its exit code, stdout and stderr.
fn update(mut command: Command) -> (Option<i32>, String, String) {
    let output = command.arg("update").output().expect("run miso update");
    let text = |bytes: Vec<u8>| String::from_utf8(bytes).expect("UTF-8");
    (
        output.status.code(),
        text(output.stdout),
        text(output.stderr),
    )
}

fn version_of(published: &Published) -> String {
    let mut command = published.home.command_for(&published.path);
    let output = command.arg("--version").output().expect("run it");
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[test]
fn a_running_daemon_is_told_to_move_to_the_new_build() {
    let published = Published::new();
    let _stop = StopDaemon(&published.home);
    let (_daemon, mut watcher) = published.start();

    let (code, stdout, stderr) = update(published.command());

    let switches = format!("{UPDATED}The daemon switches when no command is running\n");
    assert_eq!((code, stdout), (Some(0), switches), "{stderr}");
    assert!(watcher.closed_within(WAIT), "the daemon never moved on");
    let (_conn, version) = published.reconnect();
    assert_eq!(version, "0.3.0");
}

/// A Daemon of before `update`: it greets, and knows no other call.
fn serve_old_daemon(socket: &Path) {
    std::fs::create_dir_all(socket.parent().expect("a directory")).expect("create it");
    let listener = UnixListener::bind(socket).expect("bind");
    std::thread::spawn(move || {
        for stream in listener.incoming().map_while(Result::ok) {
            let mut replies = stream.try_clone().expect("clone");
            for line in BufReader::new(stream).lines().map_while(Result::ok) {
                let call: Value = serde_json::from_str(&line).expect("JSON");
                let id = serde_json::from_value(call["id"].clone()).expect("an id");
                let method = call["method"].as_str().expect("a method");
                let reply = if method == "hello" {
                    let hello = HelloResult::ours("0.2.0".parse().expect("a version"));
                    ServerMessage::ok(id, ServerResult::Hello(hello))
                } else {
                    ServerMessage::error(Some(id), RpcError::MethodNotFound(method.into()))
                };
                let reply = serde_json::to_string(&reply).expect("JSON");
                writeln!(replies, "{reply}").expect("reply");
            }
        }
    });
}

/// Both on one copy, which is put back between the two runs.
#[test]
fn it_installs_with_no_daemon_and_leaves_an_old_daemon_to_miso_restart() {
    let published = Published::new();
    let _stop = StopDaemon(&published.home);
    published.home.append_config("not toml = =");
    // The same file, which the system has checked already.
    let old = published.path.with_extension("old");
    std::fs::hard_link(&published.path, &old).expect("keep 0.2.0");

    let (code, stdout, stderr) = update(published.command());

    assert_eq!((code, stdout.as_str()), (Some(0), UPDATED), "{stderr}");
    assert_eq!(version_of(&published), "miso 0.3.0\n");
    assert!(!published.home.socket().exists(), "a daemon was started");

    std::fs::rename(&old, &published.path).expect("put 0.2.0 back");
    serve_old_daemon(&published.home.socket());

    let (code, stdout, stderr) = update(published.command());

    let restart = format!("{UPDATED}Run miso restart to switch\n");
    assert_eq!((code, stdout), (Some(0), restart), "{stderr}");
}

/// `update` that must fail, change nothing and give `reason`.
fn fails_with(published: &Published, command: Command, reason: &str) {
    let before = std::fs::read(&published.path).expect("the binary");

    let (code, stdout, stderr) = update(command);

    assert_eq!((code, stdout.as_str()), (Some(1), ""), "{stderr}");
    assert!(stderr.contains(reason), "{stderr}");
    assert!(std::fs::read(&published.path).expect("the binary") == before);
}

/// Makes `folder` read-only until dropped, so that the home can be removed.
struct ReadOnly<'a>(&'a Path);

impl<'a> ReadOnly<'a> {
    fn new(folder: &'a Path) -> Self {
        set_mode(folder, 0o500);
        Self(folder)
    }
}

impl Drop for ReadOnly<'_> {
    fn drop(&mut self) {
        set_mode(self.0, 0o700);
    }
}

fn set_mode(path: &Path, mode: u32) {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).expect("chmod");
}

/// A release server whose checksum is not its archive's.
fn serve_a_bad_checksum() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let url = format!("http://{}", listener.local_addr().expect("an address"));
    let latest = format!("{url}/releases/tag/v0.3.0");
    std::thread::spawn(move || {
        for stream in listener.incoming().map_while(Result::ok) {
            answer(
                stream,
                &latest,
                b"not the archive",
                b"0000  miso.tar.gz",
                |_| {},
            );
        }
    });
    url
}

/// The rows of the design's output table that change nothing, on one installed copy.
#[test]
fn with_nothing_to_install_it_says_why_and_changes_nothing() {
    let published = Published::new();

    let mut latest = published.command();
    latest.env("MISO_TEST_BUILD", "0.3.0+abc");
    let before = std::fs::read(&published.path).expect("the binary");
    let (code, stdout, stderr) = update(latest);
    let said = "miso 0.3.0 is the latest version\n";
    assert_eq!((code, stdout.as_str()), (Some(0), said), "{stderr}");
    assert!(std::fs::read(&published.path).expect("the binary") == before);

    let mut source = published.command();
    source.env_remove("MISO_TEST_BUILD");
    fails_with(
        &published,
        source,
        "This miso was built from source; update it the way you built it\n",
    );

    let mut offline = published.command();
    // Nothing listens on port 1.
    offline.env("MISO_TEST_RELEASES", "http://127.0.0.1:1");
    fails_with(&published, offline, "the download failed");

    let mut corrupt = published.command();
    corrupt.env("MISO_TEST_RELEASES", serve_a_bad_checksum());
    fails_with(&published, corrupt, "does not match its checksum");

    let unwritable = published.command();
    let _read_only = ReadOnly::new(published.path.parent().expect("a folder"));
    fails_with(&published, unwritable, "cannot write to");
    fails_with(&published, published.command(), "miso-installer.sh | sh");
}
