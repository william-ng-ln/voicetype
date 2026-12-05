//! Notification-area icon with the `tray-icon` crate and its context menu
//! (`muda`), built from the shared [`TrayModel`].
//!
//! Everything here runs on the main thread (see [`super::ui`]): the tray
//! lives in a thread-local, and updates from the engine are posted there.
//!
//! The menu is rebuilt from the model on every update, but never while it is
//! open: we open it ourselves on right click (instead of letting `tray-icon`
//! do it) so we know when its modal loop runs, and park updates until it
//! closes. Menu item ids are derived from their [`AppEvent`], so a click that
//! arrives just after a rebuild still maps to the right event.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

use anyhow::{Context, Result, anyhow};
use tiny_skia::{Color, FillRule, Paint, PathBuilder, Pixmap, Transform};
use tokio::sync::{mpsc, oneshot};
use tray_icon::menu::{
    CheckMenuItem, IsMenuItem, Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem, Submenu,
};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};

use super::ui;
use crate::app::AppEvent;
use crate::tray::{MenuEntry, StatusUi, TrayIcon, TrayModel};

/// The app icon (also used by the installers), with a status dot drawn on top.
const BASE_ICON_PNG: &[u8] = include_bytes!("../../../../../packaging/icons/png/32x32.png");

/// `NOTIFYICONDATAW::szTip` holds 128 UTF-16 units including the NUL.
const MAX_TOOLTIP_UNITS: usize = 127;

struct Tray {
    icon: tray_icon::TrayIcon,
    shown_icon: TrayIcon,
    model: TrayModel,
    events: mpsc::UnboundedSender<AppEvent>,
    /// The context menu's modal loop is running: don't touch the menu.
    menu_open: bool,
    /// Newest model received while the menu was open.
    pending: Option<TrayModel>,
}

thread_local! {
    static TRAY: RefCell<Option<Tray>> = const { RefCell::new(None) };
}

/// Menu item id → event, for every item ever built (a small, fixed set).
static MENU_EVENTS: LazyLock<Mutex<HashMap<MenuId, AppEvent>>> = LazyLock::new(Default::default);

/// Creates the tray icon on the main thread.
pub async fn spawn(model: TrayModel, events: mpsc::UnboundedSender<AppEvent>) -> Result<StatusUi> {
    let (done_tx, done_rx) = oneshot::channel();
    let posted = ui::post(move || {
        let _ = done_tx.send(create(model, events));
    });
    if !posted {
        return Err(anyhow!("the main message loop is not running"));
    }
    done_rx
        .await
        .map_err(|_| anyhow!("the main message loop stopped"))??;
    Ok(StatusUi::new(|model| {
        ui::post(move || update(model));
    }))
}

/// Removes the icon (called on the main thread when the loop ends).
pub fn shutdown() {
    TRAY.with(|t| {
        if let Ok(mut t) = t.try_borrow_mut() {
            t.take();
        }
    });
}

fn create(model: TrayModel, events: mpsc::UnboundedSender<AppEvent>) -> Result<()> {
    let icon = TrayIconBuilder::new()
        .with_id("voicetype")
        .with_icon(make_icon(model.icon())?)
        .with_tooltip(tooltip(&model))
        .with_menu(Box::new(build_menu(&model)))
        // We open the menu ourselves (see the module docs).
        .with_menu_on_left_click(false)
        .with_menu_on_right_click(false)
        .build()
        .context("creating the tray icon")?;

    TrayIconEvent::set_event_handler(Some(on_tray_event));
    MenuEvent::set_event_handler(Some(std::sync::Arc::new(on_menu_event)));

    TRAY.with(|t| {
        *t.borrow_mut() = Some(Tray {
            icon,
            shown_icon: model.icon(),
            model,
            events,
            menu_open: false,
            pending: None,
        })
    });
    Ok(())
}

/// Applies a new model (main thread).
fn update(model: TrayModel) {
    TRAY.with(|t| {
        let Ok(mut guard) = t.try_borrow_mut() else {
            // Re-entered from a tray-icon call: try again shortly.
            ui::post(move || update(model));
            return;
        };
        let Some(tray) = guard.as_mut() else { return };
        if tray.menu_open {
            tray.pending = Some(model);
            return;
        }
        if model == tray.model {
            return;
        }
        if model.icon() != tray.shown_icon {
            match make_icon(model.icon()) {
                Ok(icon) => {
                    if let Err(e) = tray.icon.set_icon(Some(icon)) {
                        tracing::warn!("tray icon: {e}");
                    }
                    tray.shown_icon = model.icon();
                }
                Err(e) => tracing::warn!("tray icon: {e:#}"),
            }
        }
        if let Err(e) = tray.icon.set_tooltip(Some(tooltip(&model))) {
            tracing::warn!("tray tooltip: {e}");
        }
        tray.icon.set_menu(Some(Box::new(build_menu(&model))));
        tray.model = model;
    });
}

/// `tray-icon` calls this on the main thread, from its window procedure.
fn on_tray_event(event: TrayIconEvent) {
    let TrayIconEvent::Click {
        button,
        button_state: MouseButtonState::Up,
        ..
    } = event
    else {
        return;
    };
    match button {
        MouseButton::Left => TRAY.with(|t| {
            if let Ok(t) = t.try_borrow()
                && let Some(tray) = t.as_ref()
            {
                let _ = tray.events.send(tray.model.activate_event());
            }
        }),
        MouseButton::Right => show_menu(),
        _ => {}
    }
}

fn show_menu() {
    // Mark the menu open and take a handle without keeping the RefCell
    // borrowed: show_menu() runs a modal loop that dispatches our posted jobs.
    let icon = TRAY.with(|t| {
        let mut t = t.try_borrow_mut().ok()?;
        let tray = t.as_mut()?;
        if tray.menu_open {
            return None;
        }
        tray.menu_open = true;
        Some(tray.icon.clone())
    });
    let Some(icon) = icon else { return };
    icon.show_menu();
    // Post (rather than run now) so the WM_COMMAND of the chosen item, which
    // is already queued, is handled before the menu may be rebuilt.
    ui::post(|| {
        let pending = TRAY.with(|t| {
            let mut t = t.try_borrow_mut().ok()?;
            let tray = t.as_mut()?;
            tray.menu_open = false;
            tray.pending.take()
        });
        if let Some(model) = pending {
            update(model);
        }
    });
}

/// `muda` calls this on the main thread when a menu item is chosen.
fn on_menu_event(event: MenuEvent) {
    let Some(ev) = MENU_EVENTS.lock().unwrap().get(&event.id).cloned() else {
        return;
    };
    TRAY.with(|t| {
        if let Ok(t) = t.try_borrow()
            && let Some(tray) = t.as_ref()
        {
            let _ = tray.events.send(ev);
        }
    });
}

/// Stable id for the menu item that sends `event`.
fn item_id(event: &AppEvent) -> MenuId {
    let id = MenuId::new(format!("{event:?}"));
    MENU_EVENTS
        .lock()
        .unwrap()
        .insert(id.clone(), event.clone());
    id
}

fn build_menu(model: &TrayModel) -> Menu {
    let menu = Menu::new();
    let mut label_no = 0;
    for entry in model.menu() {
        let item: Box<dyn IsMenuItem> = match entry {
            MenuEntry::Label(text) => {
                label_no += 1;
                Box::new(MenuItem::with_id(
                    format!("label{label_no}"),
                    menu_text(&text),
                    false,
                    None,
                ))
            }
            MenuEntry::Separator => Box::new(PredefinedMenuItem::separator()),
            MenuEntry::Action { label, event, .. } => Box::new(MenuItem::with_id(
                item_id(&event),
                menu_text(&label),
                true,
                None,
            )),
            MenuEntry::Check {
                label,
                checked,
                event,
            } => Box::new(CheckMenuItem::with_id(
                item_id(&event),
                menu_text(&label),
                true,
                checked,
                None,
            )),
            MenuEntry::Radio {
                label,
                options,
                selected,
            } => {
                let sub = Submenu::new(menu_text(&label), true);
                for (i, (text, event)) in options.into_iter().enumerate() {
                    let item = CheckMenuItem::with_id(
                        item_id(&event),
                        menu_text(&text),
                        true,
                        i == selected,
                        None,
                    );
                    if let Err(e) = sub.append(&item) {
                        tracing::warn!("tray menu: {e}");
                    }
                }
                Box::new(sub)
            }
        };
        if let Err(e) = menu.append(item.as_ref()) {
            tracing::warn!("tray menu: {e}");
        }
    }
    menu
}

/// Win32 menus treat `&` as a mnemonic prefix: escape it.
fn menu_text(s: &str) -> String {
    s.replace('&', "&&")
}

fn tooltip(model: &TrayModel) -> String {
    let (title, body) = model.tooltip();
    truncate_utf16(&format!("{title}\n{body}"), MAX_TOOLTIP_UNITS)
}

/// Cuts `s` to at most `max` UTF-16 units, on a character boundary.
fn truncate_utf16(s: &str, max: usize) -> String {
    let mut units = 0;
    let mut out = String::new();
    for c in s.chars() {
        units += c.len_utf16();
        if units > max {
            if out.len() > 1 {
                out.pop();
                out.push('…');
            }
            break;
        }
        out.push(c);
    }
    out
}

/// The app icon with a coloured dot for recording / processing.
fn make_icon(kind: TrayIcon) -> Result<Icon> {
    let mut pm = Pixmap::decode_png(BASE_ICON_PNG).context("decoding the tray icon")?;
    let dot = match kind {
        TrayIcon::Idle => None,
        TrayIcon::Recording => Some(Color::from_rgba8(0xE5, 0x39, 0x35, 0xFF)),
        TrayIcon::Processing => Some(Color::from_rgba8(0xFF, 0xA0, 0x00, 0xFF)),
    };
    if let Some(color) = dot {
        let size = pm.width() as f32;
        let r = size * 0.22;
        let (cx, cy) = (size - r - 0.5, size - r - 0.5);
        let mut paint = Paint {
            anti_alias: true,
            ..Default::default()
        };
        // White ring for contrast on dark and light taskbars, then the dot.
        for (radius, c) in [(r + size * 0.06, Color::WHITE), (r, color)] {
            paint.set_color(c);
            if let Some(path) = PathBuilder::from_circle(cx, cy, radius) {
                pm.fill_path(
                    &path,
                    &paint,
                    FillRule::Winding,
                    Transform::identity(),
                    None,
                );
            }
        }
    }
    // tiny-skia stores premultiplied RGBA; Icon::from_rgba wants straight alpha.
    let rgba = pm
        .pixels()
        .iter()
        .flat_map(|p| {
            let c = p.demultiply();
            [c.red(), c.green(), c.blue(), c.alpha()]
        })
        .collect();
    Ok(Icon::from_rgba(rgba, pm.width(), pm.height())?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tooltip_is_cut_on_char_boundaries() {
        assert_eq!(truncate_utf16("abc", 5), "abc");
        assert_eq!(truncate_utf16("abcdef", 4), "abc…");
        // "😀" is two UTF-16 units.
        assert_eq!(truncate_utf16("a😀b", 2), "a");
    }

    #[test]
    fn icons_render() {
        for kind in [TrayIcon::Idle, TrayIcon::Recording, TrayIcon::Processing] {
            make_icon(kind).unwrap();
        }
    }
}
