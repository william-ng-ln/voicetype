//! The status pill's window on Wayland: a wlr-layer-shell surface on the
//! overlay layer. KWin keeps it above windows, it never takes keyboard focus
//! (so dictated text still goes to the focused app), and its input region is
//! empty so clicks pass through. Content and drawing come from
//! [`crate::overlay`].

use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState, FrameCallbackData, Region},
    delegate_registry,
    output::{OutputHandler, OutputState},
    reexports::{
        calloop::{
            self, EventLoop,
            channel::{Event as ChannelEvent, Sender, channel},
        },
        calloop_wayland_source::WaylandSource,
    },
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    shell::{
        WaylandSurface,
        wlr_layer::{
            Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface,
            LayerSurfaceConfigure,
        },
    },
    shm::{Shm, ShmHandler, slot::SlotPool},
};

use smithay_client_toolkit::reexports::client::{
    Connection, QueueHandle,
    globals::registry_queue_init,
    protocol::{wl_output, wl_shm, wl_surface},
};
use tiny_skia::Pixmap;

use crate::audio::Level;
use crate::overlay::{
    Fonts, MARGIN_BOTTOM, Overlay, PillMsg, PillState, SURFACE_H, SURFACE_W, render,
};

/// Starts the overlay thread. Returns `None` if the compositor has no
/// layer-shell support.
pub fn spawn(level: Level) -> Option<Overlay> {
    let (tx, rx) = channel::<PillMsg>();
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<bool>();
    std::thread::Builder::new()
        .name("overlay".into())
        .spawn(move || {
            if let Err(e) = run(rx, level, &ready_tx) {
                tracing::warn!("overlay disabled: {e:#}");
                let _ = ready_tx.send(false);
            }
        })
        .ok()?;
    match ready_rx.recv() {
        Ok(true) => {
            let tx: Sender<PillMsg> = tx;
            // calloop's Sender is Send but not Sync: guard it for the shared handle.
            let tx = std::sync::Mutex::new(tx);
            Some(Overlay::new(move |msg| {
                let _ = tx.lock().unwrap().send(msg);
            }))
        }
        _ => None,
    }
}

fn run(
    rx: calloop::channel::Channel<PillMsg>,
    level: Level,
    ready: &std::sync::mpsc::Sender<bool>,
) -> anyhow::Result<()> {
    let conn = Connection::connect_to_env()?;
    let (globals, event_queue) = registry_queue_init(&conn)?;
    let qh = event_queue.handle();
    let mut event_loop: EventLoop<Pill> = EventLoop::try_new()?;

    let compositor = CompositorState::bind(&globals, &qh)?;
    let layer_shell = LayerShell::bind(&globals, &qh)?;
    let shm = Shm::bind(&globals, &qh)?;
    let pool = SlotPool::new((SURFACE_W * SURFACE_H * 4) as usize, &shm)?;

    WaylandSource::new(conn.clone(), event_queue)
        .insert(event_loop.handle())
        .map_err(|e| anyhow::anyhow!("wayland source: {e}"))?;
    event_loop
        .handle()
        .insert_source(rx, |event, _, pill: &mut Pill| match event {
            ChannelEvent::Msg(msg) => pill.handle(msg),
            ChannelEvent::Closed => pill.exit = true,
        })
        .map_err(|e| anyhow::anyhow!("channel source: {e}"))?;

    let _ = ready.send(true);
    let mut pill = Pill {
        registry_state: RegistryState::new(&globals),
        output_state: OutputState::new(&globals, &qh),
        compositor,
        layer_shell,
        shm,
        pool,
        qh: qh.clone(),
        layer: None,
        configured: false,
        frame_pending: false,
        scale: 1,
        state: PillState::new(level),
        fonts: Fonts::load(),
        exit: false,
    };

    while !pill.exit {
        event_loop.dispatch(None, &mut pill)?;
    }
    Ok(())
}

struct Pill {
    registry_state: RegistryState,
    output_state: OutputState,
    compositor: CompositorState,
    layer_shell: LayerShell,
    shm: Shm,
    pool: SlotPool,
    qh: QueueHandle<Pill>,

    layer: Option<LayerSurface>,
    configured: bool,
    frame_pending: bool,
    scale: i32,

    state: PillState,
    fonts: Fonts,
    exit: bool,
}

impl Pill {
    fn handle(&mut self, msg: PillMsg) {
        let was_visible = self.layer.is_some();
        self.state.apply(msg);
        match (was_visible, self.state.visible()) {
            (false, true) => self.show(),
            (true, false) => self.hide(),
            _ => self.redraw_now(),
        }
    }

    fn show(&mut self) {
        let surface = self.compositor.create_surface(&self.qh);
        // Empty input region: clicks go to whatever is underneath.
        if let Ok(region) = Region::new(&self.compositor) {
            surface.set_input_region(Some(region.wl_region()));
        }
        let layer = self.layer_shell.create_layer_surface(
            &self.qh,
            surface,
            Layer::Overlay,
            Some("voicetype-pill"),
            None,
        );
        // Anchored to the bottom edge only: centred horizontally, and placed
        // above panels because it doesn't ignore their exclusive zones.
        layer.set_anchor(Anchor::BOTTOM);
        layer.set_size(SURFACE_W, SURFACE_H);
        layer.set_margin(0, 0, MARGIN_BOTTOM, 0);
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);
        layer.set_exclusive_zone(0);
        layer.commit();
        self.layer = Some(layer);
        self.configured = false;
        self.frame_pending = false;
        self.state.restart_clock();
    }

    fn hide(&mut self) {
        self.layer = None; // dropping destroys the layer surface
        self.configured = false;
        self.frame_pending = false;
    }

    /// Redraws immediately unless an animation frame is already scheduled.
    fn redraw_now(&mut self) {
        if self.configured && !self.frame_pending {
            self.draw();
        }
    }

    fn draw(&mut self) {
        let Some(layer) = self.layer.as_ref() else {
            return;
        };
        let scale = self.scale.max(1);
        let (w, h) = (SURFACE_W as i32 * scale, SURFACE_H as i32 * scale);

        let Some(mut pixmap) = Pixmap::new(w as u32, h as u32) else {
            return;
        };
        render(&mut pixmap, scale as f32, &self.state.scene(), &self.fonts);

        let Ok((buffer, canvas)) = self
            .pool
            .create_buffer(w, h, w * 4, wl_shm::Format::Argb8888)
        else {
            return;
        };
        // tiny-skia: premultiplied RGBA. wl_shm ARGB8888 (little-endian): B, G, R, A.
        for (dst, src) in canvas
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(pixmap.data().as_chunks::<4>().0)
        {
            dst[0] = src[2];
            dst[1] = src[1];
            dst[2] = src[0];
            dst[3] = src[3];
        }

        let surface = layer.wl_surface();
        surface.set_buffer_scale(scale);
        surface.damage_buffer(0, 0, w, h);
        // Keep animating while visible; the compositor paces frame callbacks.
        surface.frame(&self.qh, FrameCallbackData(surface.clone()));
        self.frame_pending = true;
        if buffer.attach_to(surface).is_ok() {
            layer.commit();
        }
    }
}

impl CompositorHandler for Pill {
    fn scale_factor_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        factor: i32,
    ) {
        if factor != self.scale {
            self.scale = factor.max(1);
            self.redraw_now();
        }
    }

    fn transform_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: wl_output::Transform,
    ) {
    }

    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: u32) {
        self.frame_pending = false;
        // Hides itself once a language flash ends while idle.
        if self.state.tick() {
            self.draw();
        } else {
            self.hide();
        }
    }

    fn surface_enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }
    fn surface_leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }
}

impl OutputHandler for Pill {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

impl LayerShellHandler for Pill {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &LayerSurface) {
        // The compositor dropped our surface (e.g. output removed): recreate on next show.
        self.layer = None;
        self.configured = false;
        self.frame_pending = false;
        if self.state.visible() {
            self.show();
        }
    }

    fn configure(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &LayerSurface,
        _: LayerSurfaceConfigure,
        _: u32,
    ) {
        if !self.configured {
            self.configured = true;
            self.draw();
        }
    }
}

impl ShmHandler for Pill {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

delegate_registry!(Pill);

impl ProvidesRegistryState for Pill {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }
    registry_handlers![OutputState];
}

smithay_client_toolkit::delegate_dispatch2!(Pill);
