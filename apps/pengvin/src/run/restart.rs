//! Restart at the launcher: only it has the original config layers and can prepare a fresh title.
use std::fs::File;
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::process::ExitCode;

use pengvin_win32::psm;

use super::channel::Message;
use super::clock;
use super::failure::{At, Failure};
use super::report::Outcome;

pub(crate) fn can_restart() -> bool {
    crate::CHANNEL.get().is_some() && psm::can_restart()
}

/// Called on the title thread once the menu has saved. The console keeps its exit deferral
/// until it has written the reply, so this must not wait for the launcher.
pub(crate) fn request() -> Result<(), String> {
    fn notify() -> bool {
        crate::CHANNEL
            .get()
            .is_some_and(|channel| channel.write(&Message::Restart).is_ok())
    }
    if !can_restart() || !psm::restart_title(notify) {
        return Err("The title cannot restart in this run".into());
    }
    Ok(())
}

pub(super) enum After {
    End(ExitCode),
    Restart,
}

/// The launcher holds the same open file description across child processes. Each title
/// adopts its inherited copy in hold_instance, including when run through systemd-run.
#[derive(Default)]
pub(super) struct Launcher {
    instance: Option<File>,
    last_start: Option<libc::time_t>,
    same_second: usize,
}

impl Launcher {
    pub(super) fn run_id(&mut self, started: libc::time_t) -> String {
        // The performance history reader expects date-time-pid. Pad the PID on a
        // same-second restart so even that launch gets a separate log and record.
        if self.last_start.replace(started) == Some(started) {
            self.same_second += 1;
        } else {
            self.same_second = 0;
        }
        format!(
            "{}-{}{}",
            clock::compact(started),
            "0".repeat(self.same_second),
            std::process::id()
        )
    }

    pub(super) fn reserve(&mut self, game: &Path, saves: &Path) -> Result<RawFd, Failure> {
        let id = pengvin_hle::runtime::Title::from_dir(game).id;
        let dir = saves.join(format!("{id:08X}"));
        std::fs::create_dir_all(&dir).at(dir.display())?;
        let path = dir.join("instance.lock");
        // A changed config can point at a different save directory. Lock it before
        // releasing the old one, and recognize another path to the same file.
        if let Some(file) = &self.instance
            && let Ok(current) = path.metadata()
        {
            let held = file.metadata().at(path.display())?;
            if (current.dev(), current.ino()) == (held.dev(), held.ino()) {
                return Ok(file.as_raw_fd());
            }
        }
        let file = psm::reserve_instance(&path).map_err(Failure::Locked)?;
        let fd = file.as_raw_fd();
        self.instance = Some(file);
        Ok(fd)
    }

    pub(super) fn after(
        &self,
        said: &[Message],
        outcome: Outcome,
        stopped: bool,
        code: ExitCode,
    ) -> After {
        if stopped {
            return After::End(ExitCode::from(130));
        }
        if self.instance.is_some() && outcome == Outcome::Exited && said.contains(&Message::Restart)
        {
            return After::Restart;
        }
        After::End(code)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_clean_requested_close_in_a_restartable_run_relaunches() {
        let mut launcher = Launcher::default();
        let requested = &[Message::Restart];
        let ok = ExitCode::SUCCESS;
        let first = launcher.run_id(0);
        assert!(matches!(
            launcher.after(requested, Outcome::Exited, false, ok),
            After::End(_)
        ));

        let root = tempfile::tempdir().unwrap();
        launcher.reserve(root.path(), root.path()).unwrap();
        assert!(matches!(
            launcher.after(&[], Outcome::Exited, false, ok),
            After::End(_)
        ));
        assert!(
            matches!(launcher.after(requested, Outcome::Exited, true, ok), After::End(code) if code == ExitCode::from(130))
        );
        for (outcome, exit) in [
            (Outcome::DeviceLost, ok),
            (Outcome::Failed, ExitCode::FAILURE),
            (Outcome::Killed, ExitCode::from(137)),
        ] {
            assert!(
                matches!(launcher.after(requested, outcome, false, exit), After::End(code) if code == exit)
            );
        }
        assert!(matches!(
            launcher.after(requested, Outcome::Exited, false, ok),
            After::Restart
        ));
        assert_ne!(first, launcher.run_id(0));
    }

    #[test]
    fn restart_notifies_the_launcher_once_after_the_reply_deferral() {
        use std::io::{self, Read};
        use std::os::fd::{AsFd, IntoRawFd, OwnedFd};
        use std::os::unix::net::UnixStream;
        use std::time::Duration;

        use crate::run::channel::{Channel, listen};

        // The real suspension path terminates the process. Isolate its globals and
        // give it a private launcher channel and an unowned lock fd to adopt.
        const NAME: &str =
            "run::restart::tests::restart_notifies_the_launcher_once_after_the_reply_deferral";
        if std::env::args().any(|arg| arg == "restart-fixture") {
            let path = Path::new("instance.lock");
            let _fd = psm::reserve_instance(path).unwrap().into_raw_fd();
            psm::hold_instance(path).unwrap();
            let fd = io::stdin().as_fd().try_clone_to_owned().unwrap();
            assert!(crate::CHANNEL.set(Channel::adopt(fd.into_raw_fd())).is_ok());
            let reply = psm::defer_exit().unwrap();
            request().unwrap();
            assert!(request().is_err());
            crate::CHANNEL
                .get()
                .unwrap()
                .write(&Message::Checkpoint)
                .unwrap();
            drop(reply);
            let _ = io::stdin().read(&mut [0]);
            panic!("restart did not close the fixture");
        }

        let root = tempfile::tempdir().unwrap();
        let (reader, writer) = UnixStream::pair().unwrap();
        writer
            .set_read_timeout(Some(psm::EXIT_DEADLINE + Duration::from_secs(1)))
            .unwrap();
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args([NAME, "--exact", "--nocapture", "restart-fixture"])
            .current_dir(root.path())
            .stdin(OwnedFd::from(writer))
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        let mut messages = Vec::new();
        assert_eq!(listen(reader, |message, _| messages.push(message)), 0);
        assert_eq!(messages, [Message::Checkpoint, Message::Restart]);
    }

    #[test]
    fn the_launcher_keeps_the_save_lock_between_titles_and_refuses_a_busy_destination() {
        let root = tempfile::tempdir().unwrap();
        let game = root.path();
        let saves = game.join("saves");
        let other = game.join("other");
        let mut launcher = Launcher::default();
        let mut rival = Launcher::default();
        launcher.reserve(game, &saves).unwrap();
        rival.reserve(game, &other).unwrap();

        launcher.reserve(game, &saves).unwrap();
        assert!(matches!(
            launcher.reserve(game, &other),
            Err(Failure::Locked(_))
        ));
        assert!(matches!(
            rival.reserve(game, &saves),
            Err(Failure::Locked(_))
        ));
    }
}
