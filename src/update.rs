//! `miso update`: installs the latest release from the shell, whatever the `update` setting, then
//! has a running Daemon look at its binary, so that it moves on. It starts no Daemon.

use miso_client::{
    Client, ClientCall, ClientMessage, ConnectError, HelloParams, Inbound, Launcher, RpcError,
    SelfUpdateParams, ServerMessage,
};
use miso_core::build::Build;
use miso_daemon::{ReleaseError, Releases};
use semver::{BuildMetadata, Version};
use std::io::{self, Write as _};
use std::time::{Duration, Instant};
use uuid::Uuid;

/// How long the Daemon gets to answer `check`, which reads its binary and asks the release server.
const CHECK_PATIENCE: Duration = Duration::from_secs(60);
const POLL: Duration = Duration::from_millis(10);

/// Updates `build` from `releases` and returns the exit code.
pub fn run(build: &Build, releases: Releases) -> io::Result<i32> {
    let Build::Release {
        version,
        target,
        exe,
    } = build
    else {
        return Ok(fail(
            "This miso was built from source; update it the way you built it",
        ));
    };
    let mut running = version.clone();
    running.build = BuildMetadata::EMPTY;

    let installed = tokio::runtime::Runtime::new()?.block_on(async {
        match releases.latest().await? {
            Some(latest) if latest > running => {
                releases.install(&latest, target, exe).await.map(Some)
            }
            _ => Ok::<_, ReleaseError>(None),
        }
    });
    match installed {
        Ok(None) => say(&format!("miso {running} is the latest version")),
        Ok(Some(installed)) => {
            say(&format!("Updated miso {running} to {installed}"));
            if let Some(next) = move_daemon(version) {
                say(next);
            }
        }
        Err(error) => {
            tracing::error!(%error, "miso update failed");
            return Ok(fail(&error.to_string()));
        }
    }
    Ok(0)
}

/// Has a running Daemon move to the installed binary, and says how it will: `None` when none
/// runs. `version` is this build's.
fn move_daemon(version: &Version) -> Option<&'static str> {
    const SWITCHES: &str = "The daemon switches when no command is running";
    const RESTART: &str = "Run miso restart to switch";
    let told = match miso_client::hello_if_running(version.clone()) {
        Ok(None) => return None,
        Ok(Some(_)) => check(version),
        Err(error) => Err(error),
    };
    Some(match told {
        Ok(true) => SWITCHES,
        Ok(false) => RESTART,
        Err(error) => {
            tracing::warn!(%error, "the daemon was not told of the update");
            RESTART
        }
    })
}

/// Refuses to start a Daemon.
struct NoLaunch;

impl Launcher for NoLaunch {
    fn launch(&self) -> io::Result<()> {
        Err(io::ErrorKind::NotFound.into())
    }
}

/// Sends `check` to the Daemon and waits for the answer: `false` when it predates the call. Any
/// other answer will do, and so will a closed connection, which is the Daemon restarting already.
fn check(version: &Version) -> Result<bool, ConnectError> {
    let socket = miso_core::fs_private::runtime_dir().join(miso_client::SOCKET_FILE);
    let mut client = Client::connect(&socket, &NoLaunch, Duration::ZERO)?;
    client.call(ClientCall::Hello(HelloParams::ours(version.clone())))?;
    let id = Uuid::new_v4();
    let call = ClientCall::SelfUpdate(SelfUpdateParams::Check);
    client
        .send(&ClientMessage { id, call })
        .map_err(|error| ConnectError::Lost(error.to_string()))?;
    let deadline = Instant::now() + CHECK_PATIENCE;
    while Instant::now() < deadline {
        for inbound in client.drain() {
            match inbound {
                Inbound::Message(ServerMessage::Error {
                    id: Some(answered),
                    error,
                }) if answered == id => {
                    return Ok(!matches!(error, RpcError::MethodNotFound(_)));
                }
                Inbound::Message(ServerMessage::Result { id: answered, .. }) if answered == id => {
                    return Ok(true);
                }
                Inbound::Disconnected(_) => return Ok(true),
                _ => {}
            }
        }
        std::thread::sleep(POLL);
    }
    Err(ConnectError::Lost("the daemon did not answer".into()))
}

/// `println!` panics when stdout is closed.
fn say(line: &str) {
    let _ = writeln!(io::stdout(), "{line}");
}

/// Says why, and returns the exit code of a failed update.
fn fail(reason: &str) -> i32 {
    let _ = writeln!(io::stderr(), "{reason}");
    1
}
