//! Microphone permission (AVFoundation) and the login item (ServiceManagement).
//!
//! Input Monitoring (hotkeys) and Accessibility (typing) are checked where
//! they are used: `hotkeys.rs` and `output.rs`.

use anyhow::{Result, anyhow, bail};
use block2::RcBlock;
use objc2::runtime::Bool;
use objc2_av_foundation::{AVAuthorizationStatus, AVCaptureDevice, AVMediaTypeAudio};
use objc2_service_management::{SMAppService, SMAppServiceStatus};

/// Checks microphone access, asking the user if they haven't decided yet.
/// Returns a message for the user if recording can't work.
pub fn check_microphone() -> Option<String> {
    // SAFETY: reading an immutable framework constant.
    let Some(audio) = (unsafe { AVMediaTypeAudio }) else {
        return None;
    };
    // SAFETY: `audio` is a valid media type.
    let status = unsafe { AVCaptureDevice::authorizationStatusForMediaType(audio) };
    match status {
        AVAuthorizationStatus::Authorized => None,
        AVAuthorizationStatus::NotDetermined => {
            // Shows the system prompt (with Info.plist's
            // NSMicrophoneUsageDescription). Recording works once granted.
            let handler = RcBlock::new(|granted: Bool| {
                if granted.as_bool() {
                    tracing::info!("microphone access granted");
                } else {
                    tracing::warn!("microphone access denied");
                }
            });
            // SAFETY: `audio` is a valid media type; the block is 'static.
            unsafe {
                AVCaptureDevice::requestAccessForMediaType_completionHandler(audio, &handler)
            };
            None
        }
        _ => Some(
            "VoiceType không được dùng micro: bật nó trong Cài đặt hệ thống › Quyền riêng tư & \
             Bảo mật › Micro (Microphone)."
                .into(),
        ),
    }
}

/// Whether VoiceType starts at login (macOS 13+, from an .app bundle).
#[allow(dead_code)] // see `set_autostart`
pub fn autostart_enabled() -> bool {
    // SAFETY: plain ServiceManagement calls.
    unsafe { SMAppService::mainAppService().status() == SMAppServiceStatus::Enabled }
}

/// Registers / unregisters the app as a login item (macOS 13+). The user
/// may still have to approve it in System Settings › General › Login Items.
///
/// Not wired to the UI yet: the settings window has no "start at login"
/// option on macOS yet.
#[allow(dead_code)]
pub fn set_autostart(enabled: bool) -> Result<()> {
    // SAFETY: plain ServiceManagement calls.
    let service = unsafe { SMAppService::mainAppService() };
    let result = if enabled {
        unsafe { service.registerAndReturnError() }
    } else {
        unsafe { service.unregisterAndReturnError() }
    };
    result.map_err(|e| anyhow!("login item: {}", e.localizedDescription()))?;
    if enabled && unsafe { service.status() } == SMAppServiceStatus::RequiresApproval {
        bail!("login item needs approval in System Settings › General › Login Items");
    }
    Ok(())
}
