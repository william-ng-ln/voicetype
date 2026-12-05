//! VoiceType input method for Wayland compositors (zwp_input_method_v1).
//! Linux only: on other systems the binary just explains that and exits.

#[cfg(target_os = "linux")]
mod linux;

#[cfg(target_os = "linux")]
fn main() -> anyhow::Result<()> {
    linux::main()
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("voicetype-im is a Wayland input method and only runs on Linux.");
    std::process::exit(1);
}
