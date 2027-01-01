use super::super::tests::Rig;
use super::*;
use crate::test_support::answered;
use crate::turn::TurnSummary;
use miso_client::{ClientCall, Inbound, RpcError, ServerError, ServerMessage, ServerResult};
use semver::Version;

fn version(minor: u64) -> Version {
    Version::new(0, minor, 0)
}

fn available(minor: u64) -> SelfUpdateStatus {
    SelfUpdateStatus::Available {
        version: version(minor),
    }
}

fn failed(minor: u64) -> SelfUpdateStatus {
    SelfUpdateStatus::Failed {
        version: version(minor),
        reason: "no space".into(),
    }
}

fn notice(text: &str) -> Option<TurnSummary> {
    Some(TurnSummary::Notice(text.into()))
}

fn error(text: &str) -> Option<TurnSummary> {
    Some(TurnSummary::Error(text.into()))
}

/// The Daemon sends `status`; returns the notice it left.
fn told(rig: &mut Rig, status: SelfUpdateStatus) -> Option<TurnSummary> {
    rig.receive(Inbound::Message(ServerMessage::SelfUpdateStatus(status)));
    rig.store.take_notice()
}

/// Sends `/update`'s check and returns its id.
fn check(rig: &mut Rig) -> RequestId {
    assert!(rig.store.send_self_update(SelfUpdateParams::Check));
    let call = rig.calls().pop().expect("a call");
    assert!(matches!(
        call.call,
        ClientCall::SelfUpdate(SelfUpdateParams::Check)
    ));
    call.id
}

/// Answers a check with `status`; returns the notice it left.
fn checked(rig: &mut Rig, status: SelfUpdateStatus) -> Option<TurnSummary> {
    let id = check(rig);
    rig.receive(answered(id, ServerResult::SelfUpdate(status)));
    rig.store.take_notice()
}

/// Refuses a check with `error`; returns the notice it left.
fn check_refused(rig: &mut Rig, error: RpcError) -> Option<TurnSummary> {
    let id = check(rig);
    rig.receive(Inbound::Message(ServerMessage::Error {
        id: Some(id),
        error,
    }));
    rig.store.take_notice()
}

#[test]
fn each_notice_shows_for_its_status() {
    let mut rig = Rig::new();

    assert_eq!(told(&mut rig, SelfUpdateStatus::Current), None);
    assert_eq!(
        told(&mut rig, available(3)),
        notice("miso 0.3.0 is available · /update")
    );
    assert_eq!(told(&mut rig, available(3)), None, "nothing changed");
    assert_eq!(
        told(
            &mut rig,
            SelfUpdateStatus::Installing {
                version: version(3)
            }
        ),
        None
    );
    assert_eq!(
        told(
            &mut rig,
            SelfUpdateStatus::Installed {
                version: version(3)
            }
        ),
        notice(
            "miso 0.3.0 is installed and starts when no command is running · /restart to switch now"
        )
    );
    assert_eq!(
        told(&mut rig, failed(4)),
        error("Could not update to miso 0.4.0: no space")
    );
}

#[test]
fn a_failure_shows_once_per_version() {
    let mut rig = Rig::new();

    assert!(told(&mut rig, failed(3)).is_some());
    told(&mut rig, available(3));
    assert_eq!(told(&mut rig, failed(3)), None);
    assert!(told(&mut rig, failed(4)).is_some());
}

#[test]
fn update_says_when_miso_is_up_to_date_every_time() {
    let mut rig = Rig::new();

    for _ in 0..2 {
        assert_eq!(
            checked(&mut rig, SelfUpdateStatus::Current),
            notice("miso is up to date")
        );
    }
}

#[test]
fn update_shows_a_release_already_told_of() {
    let mut rig = Rig::new();
    told(&mut rig, available(3));

    assert_eq!(
        checked(&mut rig, available(3)),
        notice("miso 0.3.0 is available · /update")
    );
}

#[test]
fn update_on_a_source_build_says_so() {
    let mut rig = Rig::new();
    let message = "This miso was built from source; update it the way you built it";
    let refusal = RpcError::Server(ServerError::Io {
        message: message.into(),
    });

    assert_eq!(check_refused(&mut rig, refusal), error(message));
}

#[test]
fn update_on_an_old_daemon_says_the_check_failed() {
    let mut rig = Rig::new();

    assert_eq!(
        check_refused(&mut rig, RpcError::MethodNotFound("update".into())),
        error("could not check for an update: method not found: update")
    );
}

#[test]
fn the_status_is_kept_with_how_it_was_heard() {
    let mut rig = Rig::new();
    let heard = |rig: &Rig| rig.store.self_update().map(|update| update.heard);

    told(&mut rig, available(3));
    assert_eq!(heard(&rig), Some(Heard::AtLaunch));

    checked(&mut rig, available(3));
    told(&mut rig, available(3));
    assert_eq!(heard(&rig), Some(Heard::Asked), "the same status again");

    told(&mut rig, available(4));
    assert_eq!(heard(&rig), Some(Heard::Since));
    assert_eq!(rig.store.self_update().unwrap().status, available(4));
}

#[test]
fn a_stop_forgets_the_status() {
    let mut rig = Rig::new();
    told(&mut rig, available(3));

    rig.receive(Inbound::Message(ServerMessage::DaemonStopped));

    assert_eq!(rig.store.self_update(), None);
    assert!(!rig.store.send_self_update(SelfUpdateParams::Check));
}
