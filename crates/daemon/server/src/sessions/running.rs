//! Whether a restart would kill or lose something in any live Session.

use super::{SessionRegistry, Slot};
use miso_session::FeedHandle;

impl SessionRegistry {
    /// The feed of every live root. They are taken under the lock and read after it, so no root's
    /// loop is held up by the reader.
    pub(super) fn live_feeds(&self) -> Vec<FeedHandle> {
        self.0
            .roots
            .lock()
            .values()
            .filter_map(|slot| match slot {
                Slot::Live(root) => Some(root.feed.clone()),
                Slot::Starting(_) | Slot::Closing(_) => None,
            })
            .collect()
    }

    /// Whether any root or Subagent is running a command (`Session::is_running_command`).
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "the Self-Update restart is its caller")
    )]
    pub(crate) fn is_running_command(&self) -> bool {
        self.live_feeds().into_iter().any(|root| {
            let children = root.children().all();
            std::iter::once(root)
                .chain(children)
                .any(|feed| feed.session().is_running_command())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use crate::test_support::{Fixture, Gate, Script, eventually};
    use miso_core::protocol::{Action, Reply, ReplySender};

    async fn send(attached: &Attached, session_id: Uuid, action: Action) -> Reply {
        let (reply, answered) = ReplySender::channel();
        let sent = attached.send(Command::Request {
            request_id: Uuid::new_v4(),
            session_id,
            reply,
            action,
        });
        assert!(sent.is_ok(), "the root's loop takes the request");
        answered.await.unwrap()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_command_in_a_subagent_counts_for_its_root() {
        let gate = Gate::closed();
        let f = Fixture::new(Script::SpawnChild(gate.clone())).await;
        let env = ClientEnv::from_vars([("SHELL", "/bin/sh")]);
        let root = f
            .registry
            .open(OpenStart::New, f.launch(), env)
            .await
            .unwrap();
        let delegate = Action::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "delegate".into(),
        };
        send(&root, root.session_id(), delegate).await;
        let children = root.feed().children();
        eventually("the child runs", || !children.all().is_empty()).await;
        assert!(
            !f.registry.is_running_command(),
            "answers that stream are not commands"
        );

        let child = children.all()[0].session().id();
        let shell = Action::SubmitShell {
            submission_id: Uuid::new_v4(),
            command: "while [ ! -f release ]; do sleep 0.01; done".into(),
        };
        send(&root, child, shell).await;
        eventually("the command counts", || f.registry.is_running_command()).await;

        std::fs::write(f.launch().join("release"), "").unwrap();
        gate.open();
        eventually("the command ends", || !f.registry.is_running_command()).await;
        drop(root);
        f.settle().await;
    }
}
