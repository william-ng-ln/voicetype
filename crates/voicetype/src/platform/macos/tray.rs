//! Menu bar item (`NSStatusItem`). Content comes from the shared
//! [`TrayModel`]; all AppKit work happens on the main thread.
//!
//! Clicking the item opens its menu (the macOS convention), so
//! `TrayModel::activate_event` isn't used: "Settings…" is in the menu.

use std::cell::RefCell;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Sel};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSColor, NSControlStateValueOff, NSControlStateValueOn, NSImage, NSMenu, NSMenuItem,
    NSStatusBar, NSStatusItem, NSVariableStatusItemLength,
};
use objc2_foundation::{NSObject, NSObjectProtocol, NSString, ns_string};
use tokio::sync::mpsc;

use super::on_main;
use crate::app::AppEvent;
use crate::tray::{MenuEntry, StatusUi, TrayIcon, TrayModel};

struct TargetIvars {
    events_tx: mpsc::UnboundedSender<AppEvent>,
    /// The event of each menu item, indexed by the item's tag.
    events: RefCell<Vec<AppEvent>>,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements; MenuTarget doesn't
    // implement Drop.
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[ivars = TargetIvars]
    struct MenuTarget;

    unsafe impl NSObjectProtocol for MenuTarget {}

    impl MenuTarget {
        /// Action of every menu item.
        #[unsafe(method(itemClicked:))]
        fn item_clicked(&self, sender: Option<&AnyObject>) {
            let Some(item) = sender.and_then(|s| s.downcast_ref::<NSMenuItem>()) else {
                return;
            };
            let event = usize::try_from(item.tag())
                .ok()
                .and_then(|i| self.ivars().events.borrow().get(i).cloned());
            if let Some(event) = event {
                let _ = self.ivars().events_tx.send(event);
            }
        }
    }
);

impl MenuTarget {
    fn new(mtm: MainThreadMarker, events_tx: mpsc::UnboundedSender<AppEvent>) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(TargetIvars {
            events_tx,
            events: RefCell::new(Vec::new()),
        });
        // SAFETY: NSObject's `init` has this signature.
        unsafe { msg_send![super(this), init] }
    }
}

struct Tray {
    item: Retained<NSStatusItem>,
    target: Retained<MenuTarget>,
    last: Option<TrayModel>,
}

thread_local! {
    /// The menu bar item; only touched on the main thread.
    static TRAY: RefCell<Option<Tray>> = const { RefCell::new(None) };
}

/// Creates the menu bar item (on the main thread) and returns the handle
/// that queues model updates to it.
pub fn spawn(model: TrayModel, events: mpsc::UnboundedSender<AppEvent>) -> StatusUi {
    on_main(move |mtm| {
        let item = NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
        let target = MenuTarget::new(mtm, events);
        let mut tray = Tray {
            item,
            target,
            last: None,
        };
        tray.update(mtm, model);
        TRAY.with(|t| *t.borrow_mut() = Some(tray));
    });
    StatusUi::new(|model| {
        on_main(move |mtm| {
            TRAY.with(|t| {
                if let Some(tray) = t.borrow_mut().as_mut() {
                    tray.update(mtm, model);
                }
            })
        })
    })
}

impl Tray {
    fn update(&mut self, mtm: MainThreadMarker, model: TrayModel) {
        if self.last.as_ref() == Some(&model) {
            return;
        }
        if let Some(button) = self.item.button(mtm) {
            let (symbol, tint) = match model.icon() {
                TrayIcon::Idle => ("mic", None),
                TrayIcon::Recording => ("mic.fill", Some(NSColor::systemRedColor())),
                TrayIcon::Processing => ("ellipsis.circle", None),
            };
            let image = NSImage::imageWithSystemSymbolName_accessibilityDescription(
                &NSString::from_str(symbol),
                Some(&NSString::from_str(&model.title())),
            );
            match image {
                Some(image) => {
                    // Template images follow the menu bar's light/dark style.
                    image.setTemplate(true);
                    button.setImage(Some(&image));
                    button.setTitle(ns_string!(""));
                }
                // SF Symbols need macOS 11; show text on older systems.
                None => {
                    button.setImage(None);
                    button.setTitle(ns_string!("VT"));
                }
            }
            button.setContentTintColor(tint.as_deref());
            let (title, body) = model.tooltip();
            button.setToolTip(Some(&NSString::from_str(&format!("{title}\n{body}"))));
        }
        let menu = self.build_menu(mtm, &model);
        self.item.setMenu(Some(&menu));
        self.last = Some(model);
    }

    /// Rebuilds the whole menu (it is small) and the tag → event table.
    fn build_menu(&self, mtm: MainThreadMarker, model: &TrayModel) -> Retained<NSMenu> {
        let mut events = Vec::new();
        let menu = new_menu(mtm);
        for entry in model.menu() {
            match entry {
                MenuEntry::Label(label) => {
                    let item = menu_item(mtm, &label, None);
                    item.setEnabled(false);
                    menu.addItem(&item);
                }
                MenuEntry::Separator => menu.addItem(&NSMenuItem::separatorItem(mtm)),
                MenuEntry::Action { label, event, .. } => {
                    let item = self.action_item(mtm, &label, event, &mut events);
                    menu.addItem(&item);
                }
                MenuEntry::Check {
                    label,
                    checked,
                    event,
                } => {
                    let item = self.action_item(mtm, &label, event, &mut events);
                    item.setState(state(checked));
                    menu.addItem(&item);
                }
                MenuEntry::Radio {
                    label,
                    options,
                    selected,
                } => {
                    let submenu = new_menu(mtm);
                    for (i, (option, event)) in options.into_iter().enumerate() {
                        let item = self.action_item(mtm, &option, event, &mut events);
                        item.setState(state(i == selected));
                        submenu.addItem(&item);
                    }
                    let parent = menu_item(mtm, &label, None);
                    parent.setSubmenu(Some(&submenu));
                    menu.addItem(&parent);
                }
            }
        }
        self.target.ivars().events.replace(events);
        menu
    }

    fn action_item(
        &self,
        mtm: MainThreadMarker,
        label: &str,
        event: AppEvent,
        events: &mut Vec<AppEvent>,
    ) -> Retained<NSMenuItem> {
        let item = menu_item(mtm, label, Some(sel!(itemClicked:)));
        item.setTag(events.len() as isize);
        let target: &AnyObject = &self.target;
        // SAFETY: `target` implements `itemClicked:` and outlives the menu
        // (both are owned by `Tray`).
        unsafe { item.setTarget(Some(target)) };
        events.push(event);
        item
    }
}

fn new_menu(mtm: MainThreadMarker) -> Retained<NSMenu> {
    let menu = NSMenu::new(mtm);
    // We enable/disable items ourselves.
    menu.setAutoenablesItems(false);
    menu
}

fn menu_item(mtm: MainThreadMarker, title: &str, action: Option<Sel>) -> Retained<NSMenuItem> {
    // SAFETY: `action` is a selector the target implements (or None).
    unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &NSString::from_str(title),
            action,
            ns_string!(""),
        )
    }
}

fn state(on: bool) -> isize {
    if on {
        NSControlStateValueOn
    } else {
        NSControlStateValueOff
    }
}
