//! VoiceType daemon: `voicetype` runs it; `voicetype <command>` sends a
//! command to the running daemon (handy for KDE custom shortcuts).

use anyhow::{Context, Result};
use ksni::TrayMethods;
use tokio::sync::{mpsc, watch};

use voicetype::app::{App, AppEvent};
use voicetype::config::Config;
use voicetype::desktop::{notify, DaemonIface, Tray, TrayState, DAEMON_NAME, DAEMON_PATH};
use voicetype::hotkeys::{self, HotkeyEvent};

const COMMANDS: &[(&str, &str)] = &[
    ("toggle-dictation", "ToggleDictation"),
    ("cycle-language", "CycleLanguage"),
    ("hold-start", "HoldStart"),
    ("hold-stop", "HoldStop"),
    ("reload", "Reload"),
    ("settings", "OpenSettings"),
    ("quit", "Quit"),
];

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "voicetype=info".into()),
        )
        .init();

    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        None => run_daemon().await,
        Some("-h" | "--help" | "help") => {
            println!("Usage: voicetype [COMMAND]\n\nWithout a command, runs the daemon.\n\nCommands:");
            for (c, _) in COMMANDS {
                println!("  {c}");
            }
            Ok(())
        }
        Some(cmd) => {
            let method = COMMANDS
                .iter()
                .find(|(c, _)| *c == cmd)
                .map(|(_, m)| *m)
                .with_context(|| format!("unknown command {cmd:?} (see --help)"))?;
            let conn = zbus::Connection::session().await?;
            conn.call_method(Some(DAEMON_NAME), DAEMON_PATH, Some("org.voicetype.Daemon1"), method, &())
                .await
                .context("VoiceType daemon is not running")?;
            Ok(())
        }
    }
}

async fn run_daemon() -> Result<()> {
    let (tx, rx) = mpsc::unbounded_channel::<AppEvent>();

    let conn = match zbus::connection::Builder::session()?
        .name(DAEMON_NAME)?
        .serve_at(DAEMON_PATH, DaemonIface { tx: tx.clone() })?
        .build()
        .await
    {
        Ok(c) => c,
        Err(zbus::Error::NameTaken) => {
            eprintln!("VoiceType is already running.");
            return Ok(());
        }
        Err(e) => return Err(e).context("connecting to the session bus"),
    };

    let cfg = match Config::load() {
        Ok(c) => c,
        Err(e) => {
            notify(&conn, "Lỗi đọc cấu hình", &format!("{e:#}\nDùng cấu hình mặc định."), 0, 8000).await;
            Config::default()
        }
    };

    let tray = Tray {
        state: TrayState::Idle,
        language: cfg.language,
        llm_enabled: cfg.llm.enabled,
        output_status: String::new(),
        warning: None,
        tx: tx.clone(),
    };
    let tray = match tray.spawn().await {
        Ok(h) => Some(h),
        Err(e) => {
            tracing::warn!("system tray unavailable: {e}");
            None
        }
    };

    let (hotkeys_tx, hotkeys_rx) = watch::channel(cfg.hotkeys.clone());
    let (hk_tx, mut hk_rx) = mpsc::unbounded_channel();
    if let Some(warning) = hotkeys::spawn(hotkeys_rx, hk_tx) {
        tracing::warn!("{warning}");
        notify(&conn, "Phím tắt không hoạt động", &warning, 0, 15000).await;
        let _ = tx.send(AppEvent::Warning(Some(warning)));
    }
    {
        let tx = tx.clone();
        tokio::spawn(async move {
            while let Some(ev) = hk_rx.recv().await {
                let ev = match ev {
                    HotkeyEvent::HoldStart => AppEvent::HoldStart,
                    HotkeyEvent::HoldStop => AppEvent::HoldStop,
                    HotkeyEvent::HoldCancel => AppEvent::HoldCancel,
                    HotkeyEvent::ToggleDictation => AppEvent::ToggleDictation,
                    HotkeyEvent::CycleLanguage => AppEvent::CycleLanguage,
                };
                let _ = tx.send(ev);
            }
        });
    }

    // Quit cleanly on Ctrl+C / SIGTERM.
    {
        let tx = tx.clone();
        tokio::spawn(async move {
            let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
                .expect("signal handler");
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = term.recv() => {}
            }
            let _ = tx.send(AppEvent::Quit);
        });
    }

    let level = voicetype::audio::Level::default();
    let overlay = voicetype::overlay::spawn(level.clone());
    if overlay.is_none() {
        tracing::warn!("status pill unavailable (no layer-shell support?)");
    }

    tracing::info!("VoiceType running");
    App::new(cfg, hotkeys_tx, conn, tray, tx, level, overlay).run(rx).await;
    Ok(())
}
