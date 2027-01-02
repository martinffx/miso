//! Sizes, replay times and (`memory`) the Daemon's memory for synthetic logs as large as the ones
//! that broke resume. Ignored by default; run with
//! `cargo test --locked -p miso-daemon large_sessions_bench -- --ignored --nocapture`.
//! The dev profile is far slower than a release, so for times users see set
//! `CARGO_PROFILE_TEST_OPT_LEVEL=3 CARGO_PROFILE_TEST_DEBUG_ASSERTIONS=false`.

use super::large_sessions::{open_child, store};
use super::*;
use crate::server::attach::attach;
use miso_client::{MAX_LINE_BYTES, TurnRange, TurnsReply};
use miso_core::session_log::LogLine;
use miso_core::tool::{GateRequest, ToolResult};
use miso_core::types::event::{SessionDraft, SessionEvent};
use miso_core::types::{RunOutcome, Session, UserMessage};
use miso_session::{SessionStore, read_log, seed_log};
use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::Path;
use std::time::Instant;

mod memory;

const MIB: u64 = 1 << 20;
const RUNS: usize = 7;
const SUBAGENTS: usize = 43;
const ROOT_BYTES: u64 = 8 * MIB;
const BIG_SUBAGENT_BYTES: u64 = 10 * MIB;
const SUBAGENT_BYTES: u64 = (115 * MIB - ROOT_BYTES - BIG_SUBAGENT_BYTES) / (SUBAGENTS as u64 - 1);
const LONG_LOG_BYTES: u64 = 25_000_000;
const LONG_LOG_TURNS: u64 = 25;
const LONG_LOG_BIG_TURN_BYTES: u64 = 8_000_000;

/// `bytes` of text that looks like source, with the newlines and quotes JSON has to escape.
fn code(bytes: usize) -> String {
    const LINE: &str = "    let value = map.get(\"key\").cloned().unwrap_or_default(); // note\n";
    LINE.repeat(bytes / LINE.len() + 1)[..bytes].to_owned()
}

/// A Session whose log is written as the loop writes it: one commit for each change.
struct Author {
    session: Session,
    /// The time of the `Created` line, stamped on every later one.
    created: LogLine,
    log: BufWriter<File>,
    seq: u64,
    bytes: u64,
    calls: usize,
}

impl Author {
    /// Writes `session`, which has no turns, as the log's `Created` line.
    fn new(store: &SessionStore, session: Session, path: &Path) -> Self {
        seed_log(store, &session);
        Self {
            created: read_log(path).unwrap().remove(0),
            session,
            log: BufWriter::new(OpenOptions::new().append(true).open(path).unwrap()),
            seq: 1,
            bytes: path.metadata().unwrap().len(),
            calls: 0,
        }
    }

    fn commit<T>(&mut self, change: impl FnOnce(&mut SessionDraft) -> T) -> T {
        let mut draft = SessionDraft::new(self.session.clone());
        let value = change(&mut draft);
        let (session, events, _) = draft.into_parts();
        self.session = session;
        self.write(events);
        value
    }

    fn write(&mut self, events: Vec<SessionEvent>) {
        let count = events.len();
        for (index, event) in events.into_iter().enumerate() {
            self.seq += 1;
            let line = LogLine {
                seq: self.seq,
                at: self.created.at,
                request_id: None,
                event,
                end: index + 1 == count,
            };
            let mut encoded = serde_json::to_vec(&line).unwrap();
            encoded.push(b'\n');
            self.bytes += encoded.len() as u64;
            self.log.write_all(&encoded).unwrap();
        }
    }

    /// A prompt and a reply that calls tools until the log has grown by `bytes`.
    fn turn(&mut self, bytes: u64) {
        let until = self.bytes + bytes;
        let turn = self.commit(|draft| {
            draft
                .apply_decider(|s| s.create_pending_user_turn(UserMessage::new(code(400))))
                .unwrap()
        });
        self.commit(|draft| {
            draft
                .apply_decider(|s| s.mark_user_turn_ready(turn))
                .unwrap()
        });
        let selected =
            self.commit(|draft| draft.apply_certain_decider(Session::select_ready_user_turns));
        self.commit(|draft| {
            draft
                .apply_decider(|s| s.mark_submitting_user_turns_done(&selected))
                .unwrap()
        });
        self.commit(|draft| draft.start_assistant_turn().unwrap());
        while self.bytes < until {
            self.tool_call();
        }
        self.commit(|draft| {
            draft
                .apply_decider(Session::finalize_assistant_turn)
                .unwrap()
        });
    }

    /// One call, logged as pending, prepared, running and completed. Four in five read or run
    /// something (short arguments, long output); the fifth edits (long arguments, short output).
    fn tool_call(&mut self) {
        self.calls += 1;
        let call = self.calls;
        if call % 3 == 0 {
            self.commit(|draft| {
                let reasoning = draft.session().complete_reasoning_delta(
                    None,
                    vec![code(300)],
                    Vec::new(),
                    Some("q".repeat(2_000)),
                );
                draft.stream(&reasoning.unwrap()).unwrap();
                let text = draft.session().response_text_delta(&code(400)).unwrap();
                draft.stream(&text).unwrap();
            });
        }
        let (name, input, output) = if call % 5 == 0 {
            ("edit", code(3_000), code(200))
        } else {
            let size = [2_000, 6_000, 12_000, 24_000][call % 4];
            ("read", code(150), code(size))
        };
        let arguments = serde_json::json!({ "path": "src/lib.rs", "text": input });
        let id = self.commit(|draft| {
            draft
                .apply_decider(|s| {
                    s.append_provider_tool_call(
                        format!("fc_{call}"),
                        format!("call_{call}"),
                        name,
                        arguments.to_string(),
                    )
                })
                .unwrap()
        });
        self.commit(|draft| {
            draft
                .apply_decider(|s| s.prepare_provider_tool(id, GateRequest::new(arguments)))
                .unwrap()
        });
        self.commit(|draft| {
            draft
                .apply_decider(|s| s.start_provider_tool_item(id))
                .unwrap()
        });
        self.commit(|draft| {
            draft
                .apply_decider(|s| {
                    let result = ToolResult::from_execution(Ok(output.into()), true);
                    s.settle_provider_tool(id, result)
                })
                .unwrap()
        });
    }

    fn finish(mut self) -> Session {
        self.log.flush().unwrap();
        self.session
    }
}

/// The root the ticket describes: its Subagents, each finished and imported, then turns of its
/// own up to `ROOT_BYTES`.
fn ticket_root(store: &SessionStore) -> (Uuid, Vec<Uuid>) {
    let session = Session::default();
    let id = session.id();
    let mut root = Author::new(store, session, &store.log_path(id));
    let mut children = Vec::new();
    for index in 0..SUBAGENTS {
        let session = open_child(&root.session);
        let child_id = session.id();
        let mut child = Author::new(store, session, &store.child_log_path(id, child_id));
        child.turn(if index == 0 {
            BIG_SUBAGENT_BYTES
        } else {
            SUBAGENT_BYTES
        });
        child.commit(|draft| {
            draft
                .apply_decider(|s| {
                    s.settle_delegation(RunOutcome::Completed {
                        response: code(3_000),
                    })
                })
                .unwrap()
        });
        let child = child.finish();
        root.commit(|draft| draft.apply_certain_decider(|s| s.import_child_result(&child)));
        children.push(child_id);
    }
    let each = (ROOT_BYTES.saturating_sub(root.bytes)) / 10;
    for _ in 0..10 {
        root.turn(each);
    }
    root.finish();
    (id, children)
}

fn long_log(store: &SessionStore) -> Uuid {
    let session = Session::default();
    let id = session.id();
    let mut root = Author::new(store, session, &store.log_path(id));
    let each = (LONG_LOG_BYTES - LONG_LOG_BIG_TURN_BYTES) / (LONG_LOG_TURNS - 1);
    root.turn(LONG_LOG_BIG_TURN_BYTES);
    for _ in 1..LONG_LOG_TURNS {
        root.turn(each);
    }
    root.finish();
    id
}

/// The bytes the Server writes for `result`: its one line.
fn encoded(result: ServerResult) -> u64 {
    let message = ServerMessage::Result {
        id: Uuid::new_v4(),
        result,
    };
    serde_json::to_vec(&message).unwrap().len() as u64 + 1
}

/// The median, fastest and slowest of the times in `runs`.
fn spread(mut runs: Vec<Duration>) -> String {
    runs.sort();
    let ms = |run: Duration| run.as_secs_f64() * 1_000.0;
    format!(
        "median {:.1} ms (min {:.1}, max {:.1}, {} runs)",
        ms(runs[runs.len() / 2]),
        ms(runs[0]),
        ms(runs[runs.len() - 1]),
        runs.len()
    )
}

/// Times `run` after one untimed warm-up.
fn timed<T>(mut run: impl FnMut() -> T) -> String {
    std::hint::black_box(run());
    let runs = (0..RUNS).map(|_| {
        let start = Instant::now();
        let value = run();
        let taken = start.elapsed();
        drop(std::hint::black_box(value));
        taken
    });
    spread(runs.collect())
}

fn mib(bytes: u64) -> String {
    format!("{:.1} MiB ({bytes} bytes)", bytes as f64 / MIB as f64)
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "benchmark: run with --ignored --nocapture"]
async fn encoded_size_and_replay_time_of_the_tickets_sessions() {
    let f = Fixture::new(instant("answer")).await;
    let store = store(&f);
    let (id, children) = ticket_root(&store);
    let long = long_log(&store);

    let on_disk = |path: std::path::PathBuf| path.metadata().unwrap().len();
    let root_disk = on_disk(store.log_path(id));
    let child_disk: Vec<u64> = children
        .iter()
        .map(|child| on_disk(store.child_log_path(id, *child)))
        .collect();
    let largest_disk = *child_disk.iter().max().unwrap();
    let largest = children[child_disk.iter().position(|b| *b == largest_disk).unwrap()];

    let long_replay = timed(|| store.read(long).unwrap());
    let child_replay = timed(|| store.read_child(id, largest).unwrap());
    let root_replay = timed(|| store.read(id).unwrap());

    // What the Daemon does before a resumed root's first frame: open it, then answer `attach`.
    let (mut opens, mut attaches, mut reply) = (Vec::new(), Vec::new(), 0);
    for run in 0..=RUNS {
        let start = Instant::now();
        let attached = f.probe(id).await;
        let opened = start.elapsed();
        let (result, follow) = attach(&attached).await.unwrap();
        let answered = start.elapsed() - opened;
        // The first run warms up.
        if run > 0 {
            opens.push(opened);
            attaches.push(answered);
        }
        match &result {
            ServerResult::Snapshot(snapshot) => assert_eq!(snapshot.subagents.len(), SUBAGENTS),
            other => panic!("expected a snapshot, got {other:?}"),
        }
        reply = encoded(result);
        drop((follow, attached));
        eventually("the root closes", || f.roots().is_empty()).await;
    }

    let child_replies: Vec<u64> = children
        .iter()
        .map(|child| {
            let (seq, stored) = store.read_child_with_seq(id, *child).unwrap();
            let last = TurnRange::Last {
                n: std::num::NonZeroUsize::MAX,
            };
            let reply = TurnsReply::of(
                uuid::Uuid::nil(),
                seq,
                &stored.session,
                last,
                MAX_LINE_BYTES,
            );
            encoded(ServerResult::Turns(Box::new(reply.unwrap())))
        })
        .collect();

    let build = if cfg!(debug_assertions) {
        "dev profile, debug assertions on"
    } else {
        "debug assertions off (see the opt level set for the run)"
    };
    println!("build: {build}");
    println!("line limit: {}", mib(MAX_LINE_BYTES as u64));
    println!("on disk");
    println!("  root log:               {}", mib(root_disk));
    println!(
        "  {SUBAGENTS} Subagent logs:       {}",
        mib(child_disk.iter().sum())
    );
    println!("  largest Subagent log:   {}", mib(largest_disk));
    println!(
        "  root and Subagents:     {}",
        mib(root_disk + child_disk.iter().sum::<u64>())
    );
    println!(
        "  long log ({LONG_LOG_TURNS} turns):    {}",
        mib(on_disk(store.log_path(long)))
    );
    println!("encoded");
    println!("  attach reply:           {}", mib(reply));
    println!(
        "  largest subagent reply: {}",
        mib(*child_replies.iter().max().unwrap())
    );
    println!(
        "  old single reply:       {}",
        mib(reply + child_replies.iter().sum::<u64>())
    );
    println!("replay");
    println!("  long log:               {long_replay}");
    println!("  largest Subagent:       {child_replay}");
    println!("  root log alone:         {root_replay}");
    println!("  open the whole root:    {}", spread(opens));
    println!("  attach after the open:  {}", spread(attaches));
}
