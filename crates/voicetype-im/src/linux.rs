//! VoiceType input method (backend B) for KWin.
//!
//! KWin starts this program as the "virtual keyboard" (System Settings →
//! Keyboard → Virtual Keyboard → VoiceType) and talks to it over the
//! `zwp_input_method_v1` protocol. It exposes `org.voicetype.Output1` on the
//! session bus as `org.voicetype.InputMethod`, so the VoiceType daemon can
//! show preedit text and commit text into the focused field.
//!
//! It never grabs the keyboard, so typing is unaffected. Because KWin runs
//! only one input method at a time, it replaces fcitx5 while selected.

use anyhow::{Context, Result};
use std::sync::{Arc, Mutex};
use wayland_client::{
    Connection, Dispatch, QueueHandle, event_created_child,
    protocol::wl_registry::{self, WlRegistry},
};
use wayland_protocols::wp::input_method::zv1::client::{
    zwp_input_method_context_v1::{self, ZwpInputMethodContextV1},
    zwp_input_method_v1::{self, ZwpInputMethodV1},
};

const BUS_NAME: &str = "org.voicetype.InputMethod";
const PATH: &str = "/org/voicetype/Output";

#[derive(Default)]
struct Shared {
    context: Option<ZwpInputMethodContextV1>,
    serial: u32,
    preedit_active: bool,
}

type SharedRef = Arc<Mutex<Shared>>;

struct WlState {
    shared: SharedRef,
    input_method: Option<ZwpInputMethodV1>,
}

impl Dispatch<WlRegistry, ()> for WlState {
    fn event(
        state: &mut Self,
        registry: &WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
            && interface == "zwp_input_method_v1"
        {
            state.input_method =
                Some(registry.bind::<ZwpInputMethodV1, _, _>(name, version.min(1), qh, ()));
            tracing::info!("bound zwp_input_method_v1");
        }
    }
}

impl Dispatch<ZwpInputMethodV1, ()> for WlState {
    fn event(
        state: &mut Self,
        _: &ZwpInputMethodV1,
        event: zwp_input_method_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let mut shared = state.shared.lock().unwrap();
        match event {
            zwp_input_method_v1::Event::Activate { id } => {
                tracing::debug!("input context activated");
                if let Some(old) = shared.context.replace(id) {
                    old.destroy();
                }
                shared.serial = 0;
                shared.preedit_active = false;
            }
            zwp_input_method_v1::Event::Deactivate { context } => {
                tracing::debug!("input context deactivated");
                if shared.context.as_ref() == Some(&context) {
                    shared.context = None;
                }
                context.destroy();
            }
            _ => {}
        }
    }

    event_created_child!(WlState, ZwpInputMethodV1, [
        zwp_input_method_v1::EVT_ACTIVATE_OPCODE => (ZwpInputMethodContextV1, ()),
    ]);
}

impl Dispatch<ZwpInputMethodContextV1, ()> for WlState {
    fn event(
        state: &mut Self,
        ctx: &ZwpInputMethodContextV1,
        event: zwp_input_method_context_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwp_input_method_context_v1::Event::CommitState { serial } = event {
            let mut shared = state.shared.lock().unwrap();
            if shared.context.as_ref() == Some(ctx) {
                shared.serial = serial;
            }
        }
    }
}

struct OutputIface {
    shared: SharedRef,
    conn: Connection,
}

impl OutputIface {
    fn with_context(&self, f: impl FnOnce(&ZwpInputMethodContextV1, &mut Shared)) -> bool {
        let mut shared = self.shared.lock().unwrap();
        let Some(ctx) = shared.context.clone() else {
            return false;
        };
        f(&ctx, &mut shared);
        drop(shared);
        if let Err(e) = self.conn.flush() {
            tracing::warn!("wayland flush: {e}");
            return false;
        }
        true
    }
}

#[zbus::interface(name = "org.voicetype.Output1")]
impl OutputIface {
    fn ping(&self) -> String {
        "voicetype-im".into()
    }

    fn set_preedit(&self, text: String) -> bool {
        self.with_context(|ctx, s| {
            let len = text.len() as u32;
            ctx.preedit_styling(0, len, 2 /* underline */);
            ctx.preedit_cursor(len as i32);
            ctx.preedit_string(s.serial, text, String::new());
            s.preedit_active = len > 0;
        })
    }

    fn clear_preedit(&self) -> bool {
        self.with_context(|ctx, s| {
            if s.preedit_active {
                ctx.preedit_string(s.serial, String::new(), String::new());
                s.preedit_active = false;
            }
        })
    }

    fn commit(&self, text: String) -> bool {
        self.with_context(|ctx, s| {
            if s.preedit_active {
                ctx.preedit_string(s.serial, String::new(), String::new());
                s.preedit_active = false;
            }
            ctx.commit_string(s.serial, text);
        })
    }
}

pub fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "voicetype_im=info".into()),
        )
        .init();

    // KWin passes the connection in WAYLAND_SOCKET.
    let conn = Connection::connect_to_env().context("connecting to the Wayland compositor")?;
    let mut queue = conn.new_event_queue::<WlState>();
    let qh = queue.handle();
    conn.display().get_registry(&qh, ());

    let shared = SharedRef::default();
    let mut state = WlState {
        shared: shared.clone(),
        input_method: None,
    };
    queue.roundtrip(&mut state).context("wayland roundtrip")?;
    if state.input_method.is_none() {
        anyhow::bail!(
            "compositor does not offer zwp_input_method_v1: select VoiceType under \
             System Settings → Keyboard → Virtual Keyboard so KWin starts it"
        );
    }

    // D-Bus runs on its own thread with a small tokio runtime.
    let iface = OutputIface {
        shared,
        conn: conn.clone(),
    };
    std::thread::Builder::new()
        .name("dbus".into())
        .spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("tokio");
            rt.block_on(async move {
                let res = zbus::connection::Builder::session()
                    .and_then(|b| b.name(BUS_NAME))
                    .and_then(|b| b.serve_at(PATH, iface));
                match res {
                    Ok(b) => match b.build().await {
                        Ok(_conn) => {
                            tracing::info!("serving {BUS_NAME}");
                            std::future::pending::<()>().await;
                        }
                        Err(e) => tracing::error!("D-Bus: {e}"),
                    },
                    Err(e) => tracing::error!("D-Bus: {e}"),
                }
                std::process::exit(1);
            });
        })?;

    loop {
        queue
            .blocking_dispatch(&mut state)
            .context("wayland dispatch")?;
    }
}
