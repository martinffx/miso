//! A panic with the UI running. The default report would go to the alternate screen and be lost
//! with it, so it is written once the shell is given back, and logged.
//!
//! A panic on the thread that holds the screen ends the UI: the screen is given back at once,
//! before anything unwinds (unless it is suspended and so given back already), as a second panic
//! would abort. A panic on any other thread leaves the
//! UI running, so its report waits for quit.

use std::backtrace::{Backtrace, BacktraceStatus};
use std::io::{self, Write};
use std::panic::PanicHookInfo;
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};

use super::terminal::give_back_screen_on_panic;

/// The reports of the panics that left the UI running.
static HELD: Mutex<Vec<String>> = Mutex::new(Vec::new());
static FLUSH_LOG: OnceLock<fn()> = OnceLock::new();

/// Says how to write out the buffered log lines, for a panic that may end the process before
/// `main` does it. The flush ends the log: nothing is logged after it.
pub fn flush_log_with(flush: fn()) {
    let _ = FLUSH_LOG.set(flush);
}

/// Held for as long as the UI may run; dropping it, with the screen given back, writes the
/// reports that waited.
pub struct CrashReports;

impl CrashReports {
    /// Takes over the panic report, so it is seen once the shell has its screen back.
    pub fn install() -> Self {
        std::panic::set_hook(Box::new(report));
        Self
    }
}

impl Drop for CrashReports {
    fn drop(&mut self) {
        for report in std::mem::take(&mut *held()) {
            print(&report);
        }
        // The hook cannot be changed while unwinding, and the process is ending then anyway.
        if std::thread::panicking() {
            flush_log();
        } else {
            drop(std::panic::take_hook());
        }
    }
}

fn report(info: &PanicHookInfo<'_>) {
    // The terminal comes first: nothing after it can then keep the shell from the user.
    let held_screen = give_back_screen_on_panic();
    let report = describe(info);
    if held_screen {
        print(&report);
        tracing::error!(%report, "panic");
        flush_log();
    } else {
        tracing::error!(%report, "panic");
        held().push(report);
    }
}

/// The thread, message and location, with the backtrace when `RUST_BACKTRACE` asks for one.
fn describe(info: &PanicHookInfo<'_>) -> String {
    let thread = std::thread::current();
    let name = thread.name().unwrap_or("<unnamed>");
    let backtrace = Backtrace::capture();
    match backtrace.status() {
        BacktraceStatus::Captured => {
            format!("thread '{name}' {info}\nstack backtrace:\n{backtrace}")
        }
        _ => format!(
            "thread '{name}' {info}\nnote: run with `RUST_BACKTRACE=1` environment variable to \
             display a backtrace"
        ),
    }
}

fn print(report: &str) {
    // `eprintln!` panics when stderr is gone, as after the terminal closed.
    let _ = writeln!(io::stderr(), "{report}");
}

fn held() -> MutexGuard<'static, Vec<String>> {
    HELD.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Writes what waits to be written, for a process about to replace itself, which drops nothing.
/// It ends the log.
pub(super) fn write_out() {
    for report in std::mem::take(&mut *held()) {
        print(&report);
    }
    flush_log();
}

fn flush_log() {
    if let Some(flush) = FLUSH_LOG.get() {
        flush();
    }
}
