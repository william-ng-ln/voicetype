//! VoiceType daemon: `voicetype` runs it; `voicetype <command>` sends a
//! command to the running daemon (handy for custom desktop shortcuts).
//!
//! The main thread belongs to the platform's UI loop
//! ([`platform::run_main_loop`]); the daemon itself runs a tokio runtime on
//! another thread. See `platform/mod.rs` for the contract.

use anyhow::{Context, Result};
use tokio::sync::{mpsc, watch};

use voicetype::app::{App, AppEvent};
use voicetype::config::Config;
use voicetype::hotkeys::{self, HotkeyEvent};
use voicetype::ipc::{Command, StartError};
use voicetype::platform::{self, Backend, Notify, Platform};
use voicetype::tray::{TrayModel, TrayState};

fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "voicetype=info".into()),
        )
        .init();

    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        None => platform::run_main_loop(|| {
            tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .context("starting the tokio runtime")?
                .block_on(run_daemon())
        }),
        Some("-h" | "--help" | "help") => {
            println!(
                "Usage: voicetype [COMMAND]\n\nWithout a command, runs the daemon.\n\nCommands:"
            );
            for c in Command::ALL {
                println!("  {}", c.cli_name());
            }
            Ok(())
        }
        Some(cmd) => {
            let cmd = Command::from_cli(cmd)
                .with_context(|| format!("unknown command {cmd:?} (see --help)"))?;
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?
                .block_on(platform::send_command(cmd))
        }
    }
}

async fn run_daemon() -> Result<()> {
    let (tx, rx) = mpsc::unbounded_channel::<AppEvent>();

    let platform = match Platform::start(tx.clone()).await {
        Ok(p) => p,
        Err(StartError::AlreadyRunning) => {
            eprintln!("VoiceType is already running.");
            return Ok(());
        }
        Err(StartError::Other(e)) => return Err(e),
    };
    let notifier = platform.notifier();

    let cfg = match Config::load() {
        Ok(c) => c,
        Err(e) => {
            notifier
                .notify(
                    "Lỗi đọc cấu hình",
                    &format!("{e:#}\nDùng cấu hình mặc định."),
                    0,
                    8000,
                )
                .await;
            Config::default()
        }
    };

    let model = TrayModel {
        state: TrayState::Idle,
        language: cfg.language,
        llm_enabled: cfg.llm.enabled,
        output_status: String::new(),
        warning: None,
    };
    let tray = match platform.spawn_tray(model, tx.clone()).await {
        Ok(t) => Some(t),
        Err(e) => {
            tracing::warn!("system tray unavailable: {e:#}");
            None
        }
    };

    let (hotkeys_tx, hotkeys_rx) = watch::channel(cfg.hotkeys.clone());
    let (keys_tx, keys_rx) = mpsc::unbounded_channel();
    let (hk_tx, mut hk_rx) = mpsc::unbounded_channel();
    if let Some(warning) = platform.spawn_key_source(keys_tx) {
        tracing::warn!("{warning}");
        notifier
            .notify("Phím tắt không hoạt động", &warning, 0, 15000)
            .await;
        let _ = tx.send(AppEvent::Warning(Some(warning)));
    }
    hotkeys::spawn(hotkeys_rx, keys_rx, hk_tx);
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

    // Quit cleanly on Ctrl+C (and SIGTERM on unix).
    {
        let tx = tx.clone();
        tokio::spawn(async move {
            #[cfg(unix)]
            {
                use tokio::signal::unix::{SignalKind, signal};
                let mut term = signal(SignalKind::terminate()).expect("signal handler");
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {}
                    _ = term.recv() => {}
                }
            }
            #[cfg(not(unix))]
            let _ = tokio::signal::ctrl_c().await;
            let _ = tx.send(AppEvent::Quit);
        });
    }

    let level = voicetype::audio::Level::default();
    let overlay = platform.spawn_overlay(level.clone());
    let output = platform.text_sink(&cfg);

    tracing::info!("VoiceType running");
    App::new(cfg, hotkeys_tx, output, notifier, tray, tx, level, overlay)
        .run(rx)
        .await;
    // Keep the control channel (and single-instance lock) until the very end.
    drop(platform);
    Ok(())
}
