//! `miso acp` end to end: an editor (an SDK client over `Channel::duplex()`) against the agent, with
//! a scripted Daemon on a temporary Unix socket. One file per behaviour; `harness` is what they
//! share.

mod approvals;
mod content;
mod daemon_stopped;
mod exit;
mod failure;
mod fall_back;
mod follow;
mod harness;
mod loading;
mod new_session;
mod open;
mod options;
mod prompt;
mod questions;
mod real_loop;
mod recover;
mod reopen;
mod restart;
mod sessions;
mod stop;
mod streaming;
mod subagents;
mod trust;
mod unfinished;
mod unrestored;
mod wake;
