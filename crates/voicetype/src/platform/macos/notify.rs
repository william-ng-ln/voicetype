//! Notifications through `UNUserNotificationCenter`.
//!
//! The framework only works inside an app bundle with a bundle identifier
//! (it raises an exception otherwise), so a binary started from a terminal
//! (`cargo run`) only logs its notifications.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use block2::RcBlock;
use objc2::runtime::Bool;
use objc2_foundation::{NSBundle, NSError, NSString};
use objc2_user_notifications::{
    UNAuthorizationOptions, UNMutableNotificationContent, UNNotificationRequest,
    UNNotificationSound, UNUserNotificationCenter,
};

use crate::platform::Notify;

#[derive(Clone)]
pub struct Notifier {
    inner: Arc<Inner>,
}

struct Inner {
    /// Running from an .app bundle (so the notification center is usable).
    bundled: bool,
    authorization_requested: AtomicBool,
    next_id: AtomicU32,
}

impl Notifier {
    pub(super) fn new() -> Notifier {
        let bundled = NSBundle::mainBundle().bundleIdentifier().is_some();
        if !bundled {
            tracing::info!("not running from an app bundle: notifications are only logged");
        }
        Notifier {
            inner: Arc::new(Inner {
                bundled,
                authorization_requested: AtomicBool::new(false),
                next_id: AtomicU32::new(1),
            }),
        }
    }

    /// Asks the user once whether VoiceType may show notifications.
    fn request_authorization(&self, center: &UNUserNotificationCenter) {
        if self
            .inner
            .authorization_requested
            .swap(true, Ordering::Relaxed)
        {
            return;
        }
        let handler = RcBlock::new(|granted: Bool, error: *mut NSError| {
            if !granted.as_bool() {
                // SAFETY: the framework passes a valid NSError or null.
                let reason = unsafe { error.as_ref() }
                    .map(|e| e.localizedDescription().to_string())
                    .unwrap_or_else(|| "denied by the user".into());
                tracing::warn!("notifications not allowed: {reason}");
            }
        });
        center.requestAuthorizationWithOptions_completionHandler(
            UNAuthorizationOptions::Alert | UNAuthorizationOptions::Sound,
            &handler,
        );
    }
}

impl Notify for Notifier {
    async fn notify(&self, summary: &str, body: &str, replaces: u32, _timeout_ms: i32) -> u32 {
        tracing::info!("notification: {summary}: {body}");
        if !self.inner.bundled {
            return 0;
        }
        // Delivered notifications stay in Notification Center: the timeout
        // only applies to the banner, which macOS manages itself.
        let id = if replaces != 0 {
            replaces
        } else {
            self.inner.next_id.fetch_add(1, Ordering::Relaxed)
        };

        let center = UNUserNotificationCenter::currentNotificationCenter();
        self.request_authorization(&center);

        let content = UNMutableNotificationContent::new();
        content.setTitle(&NSString::from_str(summary));
        content.setBody(&NSString::from_str(body));
        content.setSound(Some(&UNNotificationSound::defaultSound()));
        // Reusing an identifier replaces the earlier notification.
        let identifier = NSString::from_str(&format!("voicetype-{id}"));
        let request = UNNotificationRequest::requestWithIdentifier_content_trigger(
            &identifier,
            &content,
            None,
        );
        let done = RcBlock::new(|error: *mut NSError| {
            // SAFETY: the framework passes a valid NSError or null.
            if let Some(e) = unsafe { error.as_ref() } {
                tracing::warn!("notification failed: {}", e.localizedDescription());
            }
        });
        center.addNotificationRequest_withCompletionHandler(&request, Some(&done));
        id
    }
}
