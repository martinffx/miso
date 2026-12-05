//! The Agent daemon's process-wide side. The Host lives here for both builds; the in-process
//! build uses it too. The Session Registry is the daemon's alone, so it is behind the `daemon`
//! feature.

pub(crate) mod host;
#[cfg(feature = "daemon")]
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "the daemon process is its consumer, not yet wired"
    )
)]
pub(crate) mod server;
#[cfg(feature = "daemon")]
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "the daemon process and attach are its consumers, not yet wired"
    )
)]
pub(crate) mod sessions;
#[cfg(all(test, feature = "daemon"))]
mod test_support;
