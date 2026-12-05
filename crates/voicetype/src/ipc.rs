//! The daemon's control channel: commands that the CLI (`voicetype reload`,
//! ...) and the settings window send to the running daemon.
//!
//! The transport is platform-specific (`platform::Backend::start` serves it,
//! `platform::send_command` is the client): Linux uses D-Bus
//! (`org.voicetype.Daemon1`); Windows and macOS use [`local_socket`].

use crate::app::AppEvent;

/// A command the daemon accepts from outside.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    ToggleDictation,
    CycleLanguage,
    HoldStart,
    HoldStop,
    /// Re-read the config file (the settings window sends this after saving).
    Reload,
    OpenSettings,
    Quit,
}

impl Command {
    pub const ALL: [Command; 7] = [
        Command::ToggleDictation,
        Command::CycleLanguage,
        Command::HoldStart,
        Command::HoldStop,
        Command::Reload,
        Command::OpenSettings,
        Command::Quit,
    ];

    /// Name on the command line and on the local socket wire.
    pub fn cli_name(self) -> &'static str {
        match self {
            Command::ToggleDictation => "toggle-dictation",
            Command::CycleLanguage => "cycle-language",
            Command::HoldStart => "hold-start",
            Command::HoldStop => "hold-stop",
            Command::Reload => "reload",
            Command::OpenSettings => "settings",
            Command::Quit => "quit",
        }
    }

    pub fn from_cli(name: &str) -> Option<Command> {
        Command::ALL.into_iter().find(|c| c.cli_name() == name)
    }

    /// Method name on the Linux D-Bus interface `org.voicetype.Daemon1`.
    pub fn dbus_method(self) -> &'static str {
        match self {
            Command::ToggleDictation => "ToggleDictation",
            Command::CycleLanguage => "CycleLanguage",
            Command::HoldStart => "HoldStart",
            Command::HoldStop => "HoldStop",
            Command::Reload => "Reload",
            Command::OpenSettings => "OpenSettings",
            Command::Quit => "Quit",
        }
    }

    pub fn event(self) -> AppEvent {
        match self {
            Command::ToggleDictation => AppEvent::ToggleDictation,
            Command::CycleLanguage => AppEvent::CycleLanguage,
            Command::HoldStart => AppEvent::HoldStart,
            Command::HoldStop => AppEvent::HoldStop,
            Command::Reload => AppEvent::Reload,
            Command::OpenSettings => AppEvent::OpenSettings,
            Command::Quit => AppEvent::Quit,
        }
    }
}

/// Why the daemon could not take over the control channel.
#[derive(Debug)]
pub enum StartError {
    /// Another daemon of the same user is already serving it.
    AlreadyRunning,
    Other(anyhow::Error),
}

impl From<anyhow::Error> for StartError {
    fn from(e: anyhow::Error) -> Self {
        StartError::Other(e)
    }
}

/// Control channel over a local socket: a named pipe on Windows, a unix
/// domain socket elsewhere. Used by the Windows and macOS backends; it is
/// compiled on Linux too so it can be tested there.
///
/// Wire protocol, one command per connection: the client writes the
/// command's [`Command::cli_name`] and `\n`; the server answers `ok\n` or
/// `error <message>\n` and closes.
pub mod local_socket {
    use super::{Command, StartError};
    use crate::app::AppEvent;
    use anyhow::{Context, Result, anyhow, bail};
    use interprocess::local_socket::tokio::{Listener, Stream, prelude::*};
    use interprocess::local_socket::{GenericFilePath, GenericNamespaced, ListenerOptions, Name};
    use std::path::PathBuf;
    use std::time::Duration;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::sync::mpsc;

    const TIMEOUT: Duration = Duration::from_secs(3);

    /// Where the daemon listens.
    #[derive(Debug, Clone)]
    pub enum Endpoint {
        /// A socket file (unix).
        Path(PathBuf),
        /// A namespaced name (a named pipe on Windows).
        Namespaced(String),
    }

    impl Endpoint {
        /// The current user's daemon endpoint.
        pub fn default_for_user() -> Endpoint {
            if cfg!(windows) {
                // Pipe names are machine-wide: include the user name.
                let user = std::env::var("USERNAME").unwrap_or_default();
                Endpoint::Namespaced(format!("voicetype-daemon-{user}"))
            } else {
                // $XDG_RUNTIME_DIR, or $TMPDIR (per-user on macOS).
                let dir = dirs::runtime_dir().unwrap_or_else(std::env::temp_dir);
                Endpoint::Path(dir.join("voicetype-daemon.sock"))
            }
        }

        fn name(&self) -> std::io::Result<Name<'static>> {
            match self {
                Endpoint::Path(p) => p.clone().to_fs_name::<GenericFilePath>(),
                Endpoint::Namespaced(n) => n.clone().to_ns_name::<GenericNamespaced>(),
            }
        }
    }

    /// Keeps the server running; dropping it stops listening.
    pub struct Server {
        task: tokio::task::JoinHandle<()>,
    }

    impl Drop for Server {
        fn drop(&mut self) {
            self.task.abort();
        }
    }

    /// Starts serving `endpoint`, forwarding commands to `events`. Fails with
    /// [`StartError::AlreadyRunning`] if a daemon already answers there, which
    /// makes the endpoint the single-instance lock. Needs a tokio runtime.
    pub async fn serve(
        endpoint: &Endpoint,
        events: mpsc::UnboundedSender<AppEvent>,
    ) -> Result<Server, StartError> {
        let name = endpoint
            .name()
            .context("local socket name")
            .map_err(StartError::Other)?;
        // Someone is listening: another instance. (A stale socket file left
        // by a crash refuses connections and is replaced below.)
        if Stream::connect(name.clone()).await.is_ok() {
            return Err(StartError::AlreadyRunning);
        }
        let listener = ListenerOptions::new()
            .name(name)
            .try_overwrite(true)
            .create_tokio()
            .map_err(|e| match e.kind() {
                std::io::ErrorKind::AddrInUse => StartError::AlreadyRunning,
                _ => StartError::Other(anyhow!(e).context(format!("listening on {endpoint:?}"))),
            })?;
        tracing::debug!("control socket listening on {endpoint:?}");
        let task = tokio::spawn(accept_loop(listener, events));
        Ok(Server { task })
    }

    async fn accept_loop(listener: Listener, events: mpsc::UnboundedSender<AppEvent>) {
        loop {
            match listener.accept().await {
                Ok(stream) => {
                    let events = events.clone();
                    tokio::spawn(async move {
                        if let Err(e) = tokio::time::timeout(TIMEOUT, handle(stream, events)).await
                        {
                            tracing::debug!("control client timed out: {e}");
                        }
                    });
                }
                Err(e) => {
                    tracing::warn!("control socket: {e}");
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
            }
        }
    }

    async fn handle(stream: Stream, events: mpsc::UnboundedSender<AppEvent>) {
        // `&Stream` is both AsyncRead and AsyncWrite.
        let mut line = String::new();
        if BufReader::new(&stream).read_line(&mut line).await.is_err() {
            return;
        }
        let reply = match Command::from_cli(line.trim()) {
            Some(cmd) => match events.send(cmd.event()) {
                Ok(()) => "ok\n".to_string(),
                Err(_) => "error daemon is shutting down\n".to_string(),
            },
            None => format!("error unknown command {:?}\n", line.trim()),
        };
        let _ = (&stream).write_all(reply.as_bytes()).await;
    }

    /// Sends `cmd` to the daemon at `endpoint` and waits for its answer.
    pub async fn send(endpoint: &Endpoint, cmd: Command) -> Result<()> {
        let name = endpoint.name()?;
        let exchange = async {
            let stream = Stream::connect(name)
                .await
                .context("VoiceType daemon is not running")?;
            (&stream)
                .write_all(format!("{}\n", cmd.cli_name()).as_bytes())
                .await?;
            let mut reply = String::new();
            BufReader::new(&stream).read_line(&mut reply).await?;
            Ok::<_, anyhow::Error>(reply)
        };
        let reply = tokio::time::timeout(TIMEOUT, exchange)
            .await
            .context("daemon did not answer")??;
        match reply.trim() {
            "ok" => Ok(()),
            other => bail!("daemon: {}", other.strip_prefix("error ").unwrap_or(other)),
        }
    }

    #[cfg(all(test, unix))]
    mod tests {
        use super::*;

        #[tokio::test]
        async fn round_trip_and_single_instance() {
            let dir =
                std::env::temp_dir().join(format!("voicetype-ipc-test-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            let ep = Endpoint::Path(dir.join("d.sock"));
            // A stale socket file must not block startup.
            std::fs::write(dir.join("d.sock"), b"").unwrap();

            let (tx, mut rx) = mpsc::unbounded_channel();
            let server = serve(&ep, tx.clone()).await.expect("serve");
            assert!(matches!(
                serve(&ep, tx).await,
                Err(StartError::AlreadyRunning)
            ));

            send(&ep, Command::Reload).await.unwrap();
            assert!(matches!(rx.recv().await, Some(AppEvent::Reload)));
            send(&ep, Command::Quit).await.unwrap();
            assert!(matches!(rx.recv().await, Some(AppEvent::Quit)));

            drop(server);
            tokio::time::sleep(Duration::from_millis(50)).await;
            assert!(send(&ep, Command::Reload).await.is_err());
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_names_round_trip() {
        for c in Command::ALL {
            assert_eq!(Command::from_cli(c.cli_name()), Some(c));
        }
        assert_eq!(Command::from_cli("nope"), None);
    }
}
