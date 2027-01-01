//! What the store asks the Daemon besides the Sessions: a file search, a git probe, a reload.

use super::*;

impl Remote {
    /// Asks the Daemon for the files of the root, in place of any search before it. The Daemon
    /// sends every file and the Picker ranks them.
    pub(in crate::agent) fn search_files(&mut self) {
        let id = Uuid::new_v4();
        let call = ClientCall::Files(FilesParams {
            session_id: self.root,
        });
        self.files = if self.write(id, call).is_ok() {
            Files::Asked(id)
        } else {
            Files::Found(Vec::new())
        };
    }

    /// The files of the latest search, once the Daemon has answered.
    pub(in crate::agent) fn take_files(&mut self) -> Option<Vec<FileReference>> {
        match std::mem::replace(&mut self.files, Files::Idle) {
            Files::Found(files) => Some(files),
            other => {
                self.files = other;
                None
            }
        }
    }

    /// Asks the Daemon for the Git Snapshot of the root's Workspace Root. A call that cannot be
    /// sent is answered as a failed probe, so the Runtime's schedule never waits on it.
    pub(in crate::agent) fn probe_git(&mut self) {
        let id = Uuid::new_v4();
        let call = ClientCall::Git(GitParams {
            session_id: self.root,
        });
        self.git = if self.write(id, call).is_ok() {
            Git::Asked(id)
        } else {
            Git::Answered(None)
        };
    }

    /// The answer to the latest probe, once the Daemon has given it.
    pub(in crate::agent) fn take_git(&mut self) -> Option<Option<GitSnapshot>> {
        match std::mem::replace(&mut self.git, Git::Idle) {
            Git::Answered(snapshot) => Some(snapshot),
            other => {
                self.git = other;
                None
            }
        }
    }

    /// A probe in flight when the connection drops gets no answer: it ends as a
    /// failed one.
    pub(super) fn abandon_git(&mut self) {
        if matches!(self.git, Git::Asked(_)) {
            self.git = Git::Answered(None);
        }
    }

    /// A search in flight when the connection drops gets no answer: it ends as one
    /// that found nothing.
    pub(super) fn abandon_files(&mut self) {
        if matches!(self.files, Files::Asked(_)) {
            self.files = Files::Found(Vec::new());
        }
    }

    /// Sends `/reload` with the Client config to apply once the Daemon answers successfully.
    /// Nothing is sent to a Daemon that is stopped or gone.
    pub(in crate::agent) fn reload(
        &mut self,
        config: LoadedConfig,
        model_names: ModelNames,
    ) -> bool {
        if !self.connection.reaches_daemon() {
            let reason = if self.connection.is_stopped() {
                "the daemon is stopped"
            } else {
                "the daemon is not reachable"
            };
            self.notice = Some(TurnSummary::Error(format!("could not reload: {reason}")));
            return false;
        }
        if self.reloading.is_some() {
            self.notice = Some(TurnSummary::Error(
                "could not reload: the daemon is not reachable".into(),
            ));
            return false;
        }
        let id = Uuid::new_v4();
        let call = ClientCall::Reload(ReloadParams {
            session_id: self.root,
        });
        if self.write(id, call).is_ok() {
            self.reloading = Some((id, config, model_names));
            true
        } else {
            self.notice = Some(TurnSummary::Error(
                "could not ask the daemon to reload".into(),
            ));
            false
        }
    }

    /// Takes a successful `/reload` result waiting for the UI to apply.
    pub(in crate::agent) fn take_reloaded(&mut self) -> Option<Reloaded> {
        self.reloaded.take()
    }
}
