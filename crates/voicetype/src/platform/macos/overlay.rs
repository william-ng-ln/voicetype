//! The status pill's window: a borderless, non-activating `NSPanel` above
//! the Dock, on every Space (also over full-screen apps), transparent and
//! click-through. Each frame is drawn by [`crate::overlay::render`] into a
//! tiny-skia pixmap and shown as the content view layer's `CGImage`.
//!
//! Everything runs on the main thread: messages arrive through GCD, and an
//! `NSTimer` drives the animation while the pill is visible.

use std::cell::RefCell;
use std::ptr::NonNull;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSBackingStoreType, NSColor, NSPanel, NSScreen, NSStatusWindowLevel,
    NSWindowCollectionBehavior, NSWindowStyleMask,
};
use objc2_core_foundation::{CFData, CFType};
use objc2_core_graphics::{
    CGBitmapInfo, CGColorRenderingIntent, CGColorSpace, CGDataProvider, CGImage, CGImageAlphaInfo,
    kCGColorSpaceSRGB,
};
use objc2_foundation::{NSPoint, NSRect, NSRunLoop, NSRunLoopCommonModes, NSSize, NSTimer};
use tiny_skia::Pixmap;

use super::on_main;
use crate::audio::Level;
use crate::overlay::{
    Fonts, MARGIN_BOTTOM, Overlay, PillMsg, PillState, SURFACE_H, SURFACE_W, render,
};

/// Animation frame interval while visible (the pill's animations are slow;
/// 60 fps is plenty even on ProMotion displays).
const FRAME_SECS: f64 = 1.0 / 60.0;

struct Pill {
    panel: Retained<NSPanel>,
    state: PillState,
    fonts: Fonts,
    timer: Option<Retained<NSTimer>>,
}

thread_local! {
    /// The pill; only touched on the main thread.
    static PILL: RefCell<Option<Pill>> = const { RefCell::new(None) };
}

fn with_pill(f: impl FnOnce(&mut Pill)) {
    PILL.with(|p| {
        if let Some(pill) = p.borrow_mut().as_mut() {
            f(pill)
        }
    })
}

/// Creates the (hidden) pill window on the main thread and returns the
/// handle that queues messages to it.
pub fn spawn(level: Level) -> Overlay {
    on_main(move |mtm| {
        let pill = Pill::new(mtm, level);
        PILL.with(|p| *p.borrow_mut() = Some(pill));
    });
    Overlay::new(|msg| on_main(move |mtm| with_pill(|pill| pill.handle(mtm, msg))))
}

impl Pill {
    fn new(mtm: MainThreadMarker, level: Level) -> Pill {
        let rect = NSRect::new(
            NSPoint::new(0.0, 0.0),
            NSSize::new(f64::from(SURFACE_W), f64::from(SURFACE_H)),
        );
        let panel = NSPanel::initWithContentRect_styleMask_backing_defer(
            NSPanel::alloc(mtm),
            rect,
            // Non-activating: showing it never steals focus from the app
            // the user is dictating into.
            NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel,
            NSBackingStoreType::Buffered,
            false,
        );
        // SAFETY: we keep our own reference and never `close` it.
        unsafe { panel.setReleasedWhenClosed(false) };
        panel.setOpaque(false);
        panel.setBackgroundColor(Some(&NSColor::clearColor()));
        panel.setHasShadow(false);
        panel.setIgnoresMouseEvents(true);
        // Panels hide when their app deactivates; ours is never active.
        panel.setHidesOnDeactivate(false);
        // NSStatusWindowLevel (25) is above the Dock (20) and normal windows.
        panel.setLevel(NSStatusWindowLevel);
        panel.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::FullScreenAuxiliary
                | NSWindowCollectionBehavior::Stationary
                | NSWindowCollectionBehavior::IgnoresCycle,
        );
        if let Some(view) = panel.contentView() {
            view.setWantsLayer(true);
        }
        Pill {
            panel,
            state: PillState::new(level),
            fonts: Fonts::load(),
            timer: None,
        }
    }

    fn handle(&mut self, mtm: MainThreadMarker, msg: PillMsg) {
        let was_visible = self.state.visible();
        self.state.apply(msg);
        match (was_visible, self.state.visible()) {
            (false, true) => self.show(mtm),
            (true, false) => self.hide(),
            (true, true) => self.draw(),
            (false, false) => {}
        }
    }

    fn show(&mut self, mtm: MainThreadMarker) {
        self.place(mtm);
        self.state.restart_clock();
        self.draw();
        self.panel.orderFrontRegardless();
        if self.timer.is_none() {
            let block = RcBlock::new(|_timer: NonNull<NSTimer>| with_pill(Pill::frame));
            // SAFETY: the block is 'static and only runs on the main run loop.
            let timer =
                unsafe { NSTimer::timerWithTimeInterval_repeats_block(FRAME_SECS, true, &block) };
            // Common modes: keep animating while the menu bar menu is open.
            // SAFETY: valid timer and run loop mode.
            unsafe { NSRunLoop::mainRunLoop().addTimer_forMode(&timer, NSRunLoopCommonModes) };
            self.timer = Some(timer);
        }
    }

    fn hide(&mut self) {
        if let Some(timer) = self.timer.take() {
            timer.invalidate();
        }
        self.panel.orderOut(None);
    }

    fn frame(&mut self) {
        // Hides itself once a language flash ends while idle.
        if self.state.tick() {
            self.draw();
        } else {
            self.hide();
        }
    }

    /// Centres the panel horizontally on the main screen, `MARGIN_BOTTOM`
    /// points above the Dock (`visibleFrame` excludes the Dock and menu bar).
    fn place(&self, mtm: MainThreadMarker) {
        let Some(screen) = NSScreen::mainScreen(mtm) else {
            return;
        };
        let area = screen.visibleFrame();
        let w = f64::from(SURFACE_W);
        let h = f64::from(SURFACE_H);
        let frame = NSRect::new(
            NSPoint::new(
                (area.origin.x + (area.size.width - w) / 2.0).round(),
                area.origin.y + f64::from(MARGIN_BOTTOM),
            ),
            NSSize::new(w, h),
        );
        self.panel.setFrame_display(frame, false);
    }

    fn draw(&mut self) {
        let Some(layer) = self.panel.contentView().and_then(|v| v.layer()) else {
            return;
        };
        let scale = self.panel.backingScaleFactor().max(1.0);
        let (w, h) = (
            (f64::from(SURFACE_W) * scale).round() as u32,
            (f64::from(SURFACE_H) * scale).round() as u32,
        );
        let Some(mut pixmap) = Pixmap::new(w, h) else {
            return;
        };
        render(&mut pixmap, scale as f32, &self.state.scene(), &self.fonts);
        let Some(image) = cg_image(&pixmap) else {
            return;
        };
        let contents: &CFType = &image;
        let contents: &AnyObject = contents.as_ref();
        layer.setContentsScale(scale);
        // SAFETY: a CGImage is a valid value for `contents`.
        unsafe { layer.setContents(Some(contents)) };
    }
}

/// Wraps tiny-skia's premultiplied RGBA pixels in a `CGImage` (copying them).
fn cg_image(pixmap: &Pixmap) -> Option<objc2_core_foundation::CFRetained<CGImage>> {
    let data = CFData::from_bytes(pixmap.data());
    let provider = CGDataProvider::with_cf_data(Some(&data))?;
    // SAFETY: reading an immutable framework constant.
    let space = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }))?;
    let (w, h) = (pixmap.width() as usize, pixmap.height() as usize);
    // SAFETY: the provider holds exactly w*h*4 bytes laid out as described;
    // `decode` may be null.
    unsafe {
        CGImage::new(
            w,
            h,
            8,
            32,
            w * 4,
            Some(&space),
            // RGBA in memory order, alpha premultiplied, as tiny-skia stores it.
            CGBitmapInfo(CGImageAlphaInfo::PremultipliedLast.0),
            Some(&provider),
            std::ptr::null(),
            false,
            CGColorRenderingIntent::RenderingIntentDefault,
        )
    }
}
