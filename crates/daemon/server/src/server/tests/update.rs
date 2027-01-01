//! The `update` call and the `update/status` notification.

use futures::future::{BoxFuture, FutureExt};
use miso_client::{AttachParams, SelfUpdateParams, SelfUpdateStatus};
use miso_core::build::probe::Probed;
use miso_core::config::SelfUpdateSetting;

use super::*;
use crate::test_support::{Fixture, instant};
use crate::update::{Release, ReleaseError, ReleaseSource, SelfUpdate};

/// A release host that publishes `latest`, or cannot be reached.
struct Published(Option<Version>);

impl ReleaseSource for Published {
    fn on_disk(&self) -> BoxFuture<'_, Option<Probed>> {
        async { None }.boxed()
    }

    fn latest(&self) -> BoxFuture<'_, Result<Option<Version>, ReleaseError>> {
        let answer = match &self.0 {
            Some(version) => Ok(Some(version.clone())),
            None => Err(ReleaseError::UnexpectedAnswer("offline".into())),
        };
        async { answer }.boxed()
    }

    fn install<'a>(&'a self, version: &'a Version) -> BoxFuture<'a, Result<Version, ReleaseError>> {
        async { Ok(version.clone()) }.boxed()
    }
}

/// A Server of a Daemon that runs 0.2.0, or a source build when `latest` is `None`.
fn server(f: &Fixture, latest: Option<Option<Version>>) -> Server {
    let release = latest.map(|latest| Release {
        running: Version::new(0, 2, 0),
        source: Box::new(Published(latest)),
    });
    let self_update = SelfUpdate::new(
        release,
        f.tmp.path().join("update.json"),
        Box::new(std::time::SystemTime::now),
        Box::new(|| SelfUpdateSetting::Off),
    );
    Server::new(f.registry.clone(), test_build_id()).with_self_update(self_update)
}

/// A Client of `server` with a new Session open, not yet attached.
async fn opened(f: &Fixture, server: &Server) -> (Client, Uuid) {
    let mut client = f.connect_to(server.clone(), 1 << 20);
    client.hello().await;
    let id = client.open(OpenStart::New).await;
    (client, id)
}

async fn attach(client: &mut Client, session_id: Uuid) {
    let answer = client
        .call(ClientCall::Attach(AttachParams {
            plan_reviews: false,
            session_id,
        }))
        .await;
    assert!(
        matches!(answer, Ok(ServerResult::Snapshot(_))),
        "{answer:?}"
    );
}

/// The next message that is not a Session Update.
async fn next(client: &mut Client) -> ServerMessage {
    loop {
        match client.read().await {
            ServerMessage::SessionUpdate { .. } => {}
            message => return message,
        }
    }
}

async fn status(client: &mut Client) -> SelfUpdateStatus {
    match next(client).await {
        ServerMessage::SelfUpdateStatus(status) => status,
        other => panic!("expected the status, got {other:?}"),
    }
}

/// Nothing but Session Updates arrives for a moment.
async fn no_status(client: &mut Client) {
    if let Ok(message) = tokio::time::timeout(QUIET, next(client)).await {
        panic!("expected no status, got {message:?}");
    }
}

async fn update(client: &mut Client, params: SelfUpdateParams) -> Response {
    client.call(ClientCall::SelfUpdate(params)).await
}

const QUIET: Duration = Duration::from_millis(200);

#[tokio::test(flavor = "multi_thread")]
async fn the_status_follows_the_first_attach_only() {
    let f = Fixture::new(instant("answer")).await;
    let server = server(&f, Some(Some(Version::new(0, 3, 0))));
    let (mut client, id) = opened(&f, &server).await;
    client.assert_silent(QUIET).await;

    attach(&mut client, id).await;

    assert_eq!(status(&mut client).await, SelfUpdateStatus::Current);
    attach(&mut client, id).await;
    no_status(&mut client).await;
    client.leave().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn two_clients_both_see_a_change() {
    let f = Fixture::new(instant("answer")).await;
    let server = server(&f, Some(Some(Version::new(0, 3, 0))));
    let (mut first, first_id) = opened(&f, &server).await;
    let (mut second, second_id) = opened(&f, &server).await;
    attach(&mut first, first_id).await;
    attach(&mut second, second_id).await;
    status(&mut first).await;
    status(&mut second).await;

    first
        .send(
            Uuid::new_v4(),
            ClientCall::SelfUpdate(SelfUpdateParams::Check),
        )
        .await;

    let available = SelfUpdateStatus::Available {
        version: Version::new(0, 3, 0),
    };
    assert_eq!(status(&mut second).await, available);
    // The asker gets the answer and the notification, in either order.
    let (one, other) = (next(&mut first).await, next(&mut first).await);
    for message in [one, other] {
        match message {
            ServerMessage::SelfUpdateStatus(status)
            | ServerMessage::Result {
                result: ServerResult::SelfUpdate(status),
                ..
            } => assert_eq!(status, available),
            other => panic!("unexpected {other:?}"),
        }
    }

    let skipped = update(
        &mut second,
        SelfUpdateParams::Skip {
            version: Version::new(0, 3, 0),
        },
    )
    .await;

    assert!(
        matches!(
            skipped,
            Ok(ServerResult::SelfUpdate(SelfUpdateStatus::Current))
        ),
        "{skipped:?}"
    );
    assert_eq!(status(&mut first).await, SelfUpdateStatus::Current);
    first.leave().await;
    second.leave().await;
}

fn reason(response: Response) -> String {
    match response {
        Err(RpcError::Server(ServerError::Io { message })) => message,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_check_answers_with_its_reason() {
    let f = Fixture::new(instant("answer")).await;
    let server = server(&f, Some(None));
    let (mut client, _) = opened(&f, &server).await;

    let refused = reason(update(&mut client, SelfUpdateParams::Check).await);

    assert!(refused.contains("offline"), "{refused}");
    client.hang_up().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_source_build_answers_every_action_with_an_error() {
    let f = Fixture::new(instant("answer")).await;
    let server = server(&f, None);
    let (mut client, _) = opened(&f, &server).await;

    for params in [
        SelfUpdateParams::Check,
        SelfUpdateParams::Install,
        SelfUpdateParams::Skip {
            version: Version::new(0, 3, 0),
        },
    ] {
        let refused = reason(update(&mut client, params).await);
        assert!(refused.contains("built from source"), "{refused}");
    }
    client.hang_up().await;
}

/// `miso -p` hosting the Server itself.
#[tokio::test(flavor = "multi_thread")]
async fn a_server_with_no_self_update_announces_nothing_and_refuses() {
    let f = Fixture::new(instant("answer")).await;
    let server = Server::new(f.registry.clone(), test_build_id());
    let (mut client, id) = opened(&f, &server).await;
    attach(&mut client, id).await;
    no_status(&mut client).await;

    let refused = reason(update(&mut client, SelfUpdateParams::Check).await);

    assert!(refused.contains("does not update itself"), "{refused}");
    client.leave().await;
}
