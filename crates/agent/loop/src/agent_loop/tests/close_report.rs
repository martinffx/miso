//! A root tells the registry that owns it whether its last changes reached the disk as it closed,
//! so a stop can report `NotSaved` rather than only a log line.
use super::*;
use crate::agent_loop::RootClose;
use crate::agent_loop::root_close::CloseRecord;
use std::sync::Mutex;

/// The registry's side of the close, recording what it hears for the test to read.
fn recorder() -> (Arc<Mutex<Option<bool>>>, CloseRecord) {
    let saved = Arc::new(Mutex::new(None));
    let recorded = saved.clone();
    (
        saved,
        Box::new(move |ok| *recorded.lock().unwrap() = Some(ok)),
    )
}

/// A root whose log the writer failed closed with its changes unsaved, and told the registry so.
#[tokio::test]
async fn a_root_with_an_unsaved_log_closes_reporting_it() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().into(), Project::from_cwd(dir.path()).unwrap());
    let mut runtime = LiveSession::start_mode(store.clone(), StartupSessionMode::New).unwrap();
    // The first durable commit opens the log, which the fault handle needs.
    runtime.change(|draft| miso_session::add_turn(draft, "seed"));
    runtime.flush_blocking_for_test().unwrap();
    let faults = runtime.writer_faults_for_test();
    let (commands, input) = mpsc::unbounded_channel();
    let (_seats_tx, seats_rx) = tokio::sync::watch::channel(1usize);
    let (saved, record) = recorder();

    let run = tokio::spawn(run_agent_loop(LoopConfig {
        wiring: LoopWiring {
            close: Some(RootClose::new(seats_rx, Box::new(|| true)).with_record(record)),
            ..LoopWiring::default()
        },
        ..LoopConfig::new(
            input,
            inert_provider(),
            runtime,
            Arc::new(ToolRegistry::default()),
        )
    }));
    // The stop's own interrupt is the next write, and it fails: the log is poisoned before the
    // close's flush.
    faults.fail_write_after(0);
    commands.send(Command::Shutdown).unwrap();
    run.await.unwrap().unwrap();

    assert_eq!(*saved.lock().unwrap(), Some(false));
}

/// A root that saved its last changes says so, so a stop is not told otherwise.
#[tokio::test]
async fn a_root_that_saved_closes_reporting_it() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().into(), Project::from_cwd(dir.path()).unwrap());
    let mut runtime = LiveSession::start_mode(store.clone(), StartupSessionMode::New).unwrap();
    runtime.change(|draft| miso_session::add_turn(draft, "seed"));
    let (commands, input) = mpsc::unbounded_channel();
    let (_seats_tx, seats_rx) = tokio::sync::watch::channel(1usize);
    let (saved, record) = recorder();

    let run = tokio::spawn(run_agent_loop(LoopConfig {
        wiring: LoopWiring {
            close: Some(RootClose::new(seats_rx, Box::new(|| true)).with_record(record)),
            ..LoopWiring::default()
        },
        ..LoopConfig::new(
            input,
            inert_provider(),
            runtime,
            Arc::new(ToolRegistry::default()),
        )
    }));
    commands.send(Command::Shutdown).unwrap();
    run.await.unwrap().unwrap();

    assert_eq!(*saved.lock().unwrap(), Some(true));
}
