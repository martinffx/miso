//! The memory of a Daemon holding a root the size of the ticket's, before and after its history is
//! dropped. The Client is in the same process and holds no turns; the `claude` process is a
//! scripted one, so what is counted for it is the Daemon's own copy of what that process saw.

use super::*;
use crate::test_support::{skip, unload};
use miso_core::config::ModelId;
use miso_core::project::ClientEnv;
use miso_provider_claude::{FakeClaude, says};
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

/// The bytes allocated and not yet freed. Resident memory also holds what the allocator keeps.
static LIVE: AtomicUsize = AtomicUsize::new(0);

/// Counts for the whole of this crate's test binary, which is the only way to install it.
struct Counting;

#[global_allocator]
static HEAP: Counting = Counting;

// SAFETY: every call is passed to `System` as it came; only a count is kept beside it.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        LIVE.fetch_add(layout.size(), Ordering::Relaxed);
        // SAFETY: as the caller of this method promises.
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        LIVE.fetch_add(layout.size(), Ordering::Relaxed);
        // SAFETY: as the caller of this method promises.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
        // SAFETY: as the caller of this method promises.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        LIVE.fetch_add(new_size, Ordering::Relaxed);
        LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
        // SAFETY: as the caller of this method promises.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

/// Reads what the Server has sent until it is quiet, and keeps none of it.
async fn drain(client: &mut Client) {
    let quiet = Duration::from_millis(500);
    while let Ok(next) = tokio::time::timeout(quiet, client.reader.next()).await {
        assert!(next.unwrap().is_some(), "the connection ended");
    }
    client.updates = VecDeque::new();
}

/// Prints the Daemon's memory now, and returns the live heap.
async fn measure(client: &mut Client, point: &str) -> usize {
    drain(client).await;
    let live = LIVE.load(Ordering::Relaxed);
    let pid = std::process::id().to_string();
    let ps = std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", &pid])
        .output()
        .unwrap();
    let resident: u64 = String::from_utf8(ps.stdout)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let mib = |bytes: u64| bytes as f64 / MIB as f64;
    println!(
        "| {point:<40} | {:>9.1} MiB | {:>9.1} MiB |",
        mib(live as u64),
        mib(resident * 1024)
    );
    live
}

#[tokio::test]
#[ignore = "benchmark: run with --ignored --nocapture"]
async fn memory_of_an_idle_daemon_with_the_tickets_sessions() {
    let f = Fixture::new(instant("unused")).await;
    let (id, _) = ticket_root(&store(&f));
    let claude = FakeClaude::new();
    claude.reply(says("ok"));

    println!("| point | live heap | resident |");
    println!("|---|---|---|");
    let mut client = f.connect();
    client.hello().await;
    measure(&mut client, "no root open").await;

    // `LC_ALL` only keeps the scripted `claude` quick over a long line.
    let env: ClientEnv = claude.env(&[("SHELL", "/bin/sh"), ("LC_ALL", "C")]);
    let root = f
        .registry
        .open(OpenStart::Resume { id }, f.launch(), env)
        .await
        .unwrap();
    client.open(OpenStart::Resume { id }).await;
    client.attach_snapshot(id).await;
    let opened = measure(&mut client, "open, Client attached").await;

    let model: ModelId = "claude-agent/opus".parse().unwrap();
    client.request(id, Action::SetModel(model)).await;
    client.submit(id, "and now?").await;
    // The turn ends once the history can be followed and nothing of it runs.
    until_session(&root, |session| {
        answered(session, "ok") && !session.is_executing()
    })
    .await;
    measure(&mut client, "after a turn on claude-agent").await;

    unload(&root).await;
    let unloaded = measure(&mut client, "TTL over, `claude` process kept").await;
    assert_eq!(claude.starts().len(), 1);

    skip(Duration::from_secs(5 * 60)).await;
    claude.starts()[0].gone().await;
    let closed = measure(&mut client, "`claude` process closed when idle").await;

    assert!(
        f.model.received_requests().await.unwrap().is_empty(),
        "the mock model keeps what it is sent, which would be counted"
    );
    assert!(unloaded < opened && closed < unloaded);
    drop(root);
    client.leave().await;
}
