//! `miso -p`: reads the prompt and stdin, picks a connection, and turns the run's end or a signal
//! into an exit code.
//!
//! The main thread owns the `Hosted` and is the only one to stop it. The run is on a thread of its
//! own, because it can be stuck writing its answer to a pipe nobody reads, and hands over the
//! `Hosted` before it opens a Session. Nothing is buffered on the way to the main thread, so once
//! that has decided to end, no Session can open behind its back.

use std::error::Error;
use std::io::{self, IsTerminal, Read, Write};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{self, SyncSender};
use std::thread;

use miso_client::{
    AttachParams, Client, ClientCall, DetachedDaemon, Follow, OpenParams, Patience, Replicas,
    RequestParams, Seated, ServerResult, Target,
};
use miso_core::command::registry::{RecognizedSlash, recognize};
use miso_core::input_limits::{MAX_PIPED_TEXT_BYTES, input_fits};
use miso_core::project::ClientEnv;
use miso_core::protocol::{Action, SubmissionError};
use miso_core::types::{PipedText, PipedTextError};
use miso_daemon::{DaemonInputs, FAST_WAIT, Hosted, SAVE_WAIT};
use miso_print::{Ended, Inbox, Output, Reach};
use tokio::signal::unix::{SignalKind, signal};

use crate::cli::PrintOptions;

const INTERRUPTED: i32 = 130;

/// What the main thread waits for.
enum Event {
    /// No Daemon runs, so this process serves the Session.
    Hosting(Hosted),
    Ended(Ended),
    Signal(i32),
}

/// Answers one prompt from `cwd` and returns the exit code. An error is one from before the run,
/// not yet on stderr. The caller exits at once: the run's thread may still be stuck. `exe` is the
/// `miso` a Daemon is started from.
pub fn run(
    options: PrintOptions,
    cwd: PathBuf,
    inputs: DaemonInputs,
    exe: PathBuf,
) -> io::Result<i32> {
    check_prompt(&options.prompt).map_err(io::Error::other)?;
    // Before the signals are taken over, so Ctrl-C still ends a wait for stdin at once.
    let piped = piped_text(io::stdin())?;
    let (interrupter, inbox) = Inbox::new();
    let (events, arrived) = mpsc::sync_channel(0);
    watch_signals(events.clone())?;
    thread::Builder::new()
        .name("miso-print".into())
        .spawn(move || {
            let run = || answer(options, piped, cwd, inputs, exe, &inbox, &events);
            // A panic must end the process, not leave the main thread waiting.
            let ended = match catch_unwind(AssertUnwindSafe(run)) {
                Ok(Ok(ended)) => ended,
                Ok(Err(error)) => {
                    tracing::error!(%error, "print failed");
                    let _ = writeln!(io::stderr(), "Error: {error}");
                    Ended::Failed
                }
                Err(_) => Ended::Failed,
            };
            let _ = events.send(Event::Ended(ended));
        })?;

    let ctrl_c = SignalKind::interrupt().as_raw_value();
    let mut hosted = None;
    let mut interrupted = false;
    let (code, wait) = loop {
        match arrived.recv().map_err(io::Error::other)? {
            Event::Hosting(started) => hosted = Some(started),
            Event::Signal(signal) if signal == ctrl_c && !interrupted => {
                interrupted = true;
                interrupter.interrupt();
            }
            Event::Signal(signal) => break (128 + signal, FAST_WAIT),
            Event::Ended(_) if interrupted => break (INTERRUPTED, SAVE_WAIT),
            Event::Ended(Ended::Interrupted) => break (INTERRUPTED, SAVE_WAIT),
            Event::Ended(Ended::Finished) => break (0, SAVE_WAIT),
            Event::Ended(Ended::Failed) => break (1, SAVE_WAIT),
        }
    };
    if let Some(Err(not_saved)) = hosted.map(|hosted| hosted.stop(wait)) {
        tracing::warn!(%not_saved, "print ended early");
        // On a thread: the run may hold stderr, stuck in a write to it.
        let (done, written) = mpsc::channel();
        thread::spawn(move || {
            let _ = writeln!(io::stderr(), "{not_saved}");
            let _ = done.send(());
        });
        let _ = written.recv_timeout(FAST_WAIT);
    }
    Ok(code)
}

/// Refuses what the Agent would, before anything is opened, and built-ins, which are for the TUI.
fn check_prompt(prompt: &str) -> Result<(), String> {
    if !input_fits(prompt) {
        return Err(SubmissionError::TooLarge.to_string());
    }
    if prompt.trim().is_empty() {
        return Err(SubmissionError::Blank.to_string());
    }
    let builtin = match recognize(prompt) {
        RecognizedSlash::Text | RecognizedSlash::Unknown(_) => return Ok(()),
        RecognizedSlash::Empty => "",
        RecognizedSlash::Command(resolved) => resolved.command.name,
    };
    Err(format!("/{builtin} is a command, which -p does not run"))
}

/// What is piped in, if anything: never waits for a person to type.
fn piped_text(stdin: io::Stdin) -> io::Result<Option<PipedText>> {
    if stdin.is_terminal() {
        return Ok(None);
    }
    let mut bytes = Vec::new();
    stdin
        .lock()
        .take(MAX_PIPED_TEXT_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| io::Error::other(format!("could not read stdin: {error}")))?;
    // First, because the cut can split a character.
    if bytes.len() > MAX_PIPED_TEXT_BYTES {
        return Err(io::Error::other(PipedTextError::TooLarge));
    }
    let text = std::str::from_utf8(&bytes)
        .map_err(|_| io::Error::other("Piped input is not UTF-8 text."))?;
    match PipedText::parse(text) {
        Err(PipedTextError::Empty) => Ok(None),
        parsed => parsed.map(Some).map_err(io::Error::other),
    }
}

/// Sends each Ctrl-C, SIGTERM and SIGHUP to the main thread.
fn watch_signals(events: SyncSender<Event>) -> io::Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .build()?;
    let kinds = [
        SignalKind::interrupt(),
        SignalKind::terminate(),
        SignalKind::hangup(),
    ];
    let entered = runtime.enter();
    let (mut interrupt, mut terminate, mut hangup) =
        (signal(kinds[0])?, signal(kinds[1])?, signal(kinds[2])?);
    drop(entered);
    thread::Builder::new()
        .name("miso-print-signals".into())
        .spawn(move || {
            loop {
                let kind = runtime.block_on(async {
                    tokio::select! {
                        _ = interrupt.recv() => kinds[0],
                        _ = terminate.recv() => kinds[1],
                        _ = hangup.recv() => kinds[2],
                    }
                });
                if events.send(Event::Signal(kind.as_raw_value())).is_err() {
                    break;
                }
            }
        })
        .map(drop)
}

/// Opens the Session, on the running Daemon or in this process, and runs the prompt in it.
fn answer(
    options: PrintOptions,
    piped: Option<PipedText>,
    cwd: PathBuf,
    inputs: DaemonInputs,
    exe: PathBuf,
    inbox: &Inbox,
    events: &SyncSender<Event>,
) -> Result<Ended, Box<dyn Error>> {
    let open = OpenParams {
        start: options.start,
        cwd,
        env: ClientEnv::capture().utf8_vars(),
    };
    // Only looked for, never launched.
    let target = Arc::new(Target::current(
        inputs.version.clone(),
        Arc::new(DetachedDaemon(exe)),
    ));
    // Only a Daemon can go away and come back, and then it may be started.
    let mut reach = None;
    let mut seated = match Client::open_session_if_running(&target, &open)? {
        Some(seated) => {
            reach = Some(Reach {
                target: target.clone(),
                // The launch folder may have become a repository of its own by the reconnect.
                open: OpenParams {
                    cwd: seated.opened.origin.workspace_root().to_path_buf(),
                    ..open.clone()
                },
                patience: Patience::default(),
            });
            seated
        }
        None => {
            let (stream, hosted) = Hosted::start(inputs)?;
            if events.send(Event::Hosting(hosted)).is_err() {
                // The process is ending.
                return Ok(Ended::Interrupted);
            }
            Client::open_session_on_stream(stream, &target.version, &open)?
        }
    };
    // Opening can take a while. A Ctrl-C during it must leave the Session's permissions alone.
    if inbox.interrupted() {
        return Ok(Ended::Interrupted);
    }
    if options.yolo {
        turn_yolo_on(&mut seated)?;
    }
    let output = Output {
        stdout: io::stdout(),
        stdout_is_terminal: io::stdout().is_terminal(),
        stderr: io::stderr(),
    };
    Ok(miso_print::run(
        seated,
        &options.prompt,
        piped,
        reach,
        inbox,
        output,
    ))
}

/// Turns Yolo Mode on for the Session, which saves it, and takes a Snapshot that has it.
fn turn_yolo_on(seated: &mut Seated) -> Result<(), Box<dyn Error>> {
    // The run refuses a busy Session, so the work in it must not be let loose first.
    if Follow::new(Replicas::new((*seated.snapshot).clone())).is_busy() {
        return Ok(());
    }
    let session_id = seated.opened.session_id;
    let action = Action::SetYolo(true);
    // Answered before the prompt is sent: a Daemon can close a new Session that gets both at once.
    seated
        .client
        .call(ClientCall::Request(RequestParams { session_id, action }))?;
    let attach = ClientCall::Attach(AttachParams {
        plan_reviews: false,
        session_id,
    });
    match seated.client.call(attach)? {
        ServerResult::Snapshot(snapshot) if snapshot.session.yolo() => {
            seated.snapshot = snapshot;
            Ok(())
        }
        _ => Err("could not turn yolo on for the session".into()),
    }
}
