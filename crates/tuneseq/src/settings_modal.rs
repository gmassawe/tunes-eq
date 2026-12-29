//! Native Libadwaita Settings (`AdwPreferencesDialog`) and About (`AdwAboutDialog`) dialogs.
//!
//! Moves Appearance, Visualizer/EQ behavior, and Audio Engine startup preferences out of the
//! primary hamburger menu into a structured, keyboard-accessible Preferences dialog, and
//! provides a polished About dialog with live runtime info and GitHub repository links.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

use gtk4::prelude::*;
use gtk4::{Align, Box as GtkBox, Orientation, ToggleButton};
use libadwaita as adw;
use libadwaita::prelude::*;
use tunes_common::constants::APP_NAME;
use tunes_common::ipc::{EngineStatus, IpcRequest, IpcResponse};

use crate::cli::CliTheme;
use crate::ipc_client::IpcClient;

pub const DEVELOPER_NAME: &str = "George Massawe";
pub const WEBSITE_URL: &str = "https://tuneseq.app";
pub const REPO_URL: &str = "https://github.com/gmassawe/tunes-eq";
pub const ISSUES_URL: &str = "https://github.com/gmassawe/tunes-eq/issues";
pub const SNAP_STORE_URL: &str = "https://snapcraft.io/tuneseq";

#[derive(Clone)]
pub struct SettingsBindings {
    pub current_theme: Rc<Cell<CliTheme>>,
    pub on_theme_changed: Rc<dyn Fn(CliTheme)>,
    pub spec_enabled: Arc<AtomicBool>,
    pub on_spectrum_toggled: Rc<dyn Fn(bool)>,
    pub spec_interval_ms: Arc<AtomicU64>,
    pub grid_lines_enabled: Rc<Cell<bool>>,
    pub on_grid_toggled: Rc<dyn Fn(bool)>,
    pub extended_range_enabled: Rc<Cell<bool>>,
    pub on_extended_range_toggled: Rc<dyn Fn(bool)>,
    pub background_mode: Arc<AtomicBool>,
    pub autostart_enabled: Rc<Cell<bool>>,
    pub client: IpcClient,
    pub on_toast: Rc<dyn Fn(&str)>,
}

pub fn present_settings_dialog(parent: &adw::ApplicationWindow, bindings: SettingsBindings) {
    let dialog = adw::PreferencesDialog::builder()
        .title("Settings")
        .content_width(540)
        .content_height(560)
        .build();

    let page = adw::PreferencesPage::builder()
        .title("General")
        .icon_name("preferences-system-symbolic")
        .build();

    // =========================================================================
    // Group 1: Appearance
    // =========================================================================
    let appearance_group = adw::PreferencesGroup::builder()
        .title("Appearance")
        .description("Choose how tunesEQ adapts to your desktop color scheme.")
        .build();

    let theme_row = adw::ActionRow::builder()
        .title("Color Theme")
        .subtitle("Follow system preference or select Light Studio Silver / Dark Studio Midnight")
        .build();

    let theme_seg = GtkBox::new(Orientation::Horizontal, 2);
    theme_seg.add_css_class("segmented-group");
    theme_seg.set_valign(Align::Center);

    let active_theme = bindings.current_theme.get();
    let btn_sys = ToggleButton::builder()
        .label("System")
        .active(active_theme == CliTheme::System)
        .css_classes(["segmented-btn"])
        .build();
    let btn_light = ToggleButton::builder()
        .label("Light")
        .group(&btn_sys)
        .active(active_theme == CliTheme::Light)
        .css_classes(["segmented-btn"])
        .build();
    let btn_dark = ToggleButton::builder()
        .label("Dark")
        .group(&btn_sys)
        .active(active_theme == CliTheme::Dark)
        .css_classes(["segmented-btn"])
        .build();

    for (btn, mode) in [
        (&btn_sys, CliTheme::System),
        (&btn_light, CliTheme::Light),
        (&btn_dark, CliTheme::Dark),
    ] {
        let theme_cell = Rc::clone(&bindings.current_theme);
        let on_theme = Rc::clone(&bindings.on_theme_changed);
        btn.connect_toggled(move |b| {
            if b.is_active() {
                theme_cell.set(mode);
                on_theme(mode);
            }
        });
    }

    theme_seg.append(&btn_sys);
    theme_seg.append(&btn_light);
    theme_seg.append(&btn_dark);
    theme_row.add_suffix(&theme_seg);
    appearance_group.add(&theme_row);
    page.add(&appearance_group);

    // =========================================================================
    // Group 2: Equalizer & Visualizer
    // =========================================================================
    let eq_group = adw::PreferencesGroup::builder()
        .title("Equalizer and Visualizer")
        .description("Configure real-time visual feedback and fader travel range.")
        .build();

    let spec_row = adw::SwitchRow::builder()
        .title("Live LED Spectrum Analyzer")
        .subtitle("Show real-time RustFFT frequency bars matched to your active EQ bands")
        .active(bindings.spec_enabled.load(Ordering::Acquire))
        .build();
    {
        let on_spec = Rc::clone(&bindings.on_spectrum_toggled);
        spec_row.connect_active_notify(move |row| {
            on_spec(row.is_active());
        });
    }

    let fps_row = adw::SwitchRow::builder()
        .title("High Frame Rate Spectrum (60 FPS)")
        .subtitle("Poll spectrum at 60 FPS; default 30 FPS keeps laptop CPU usage lower")
        .active(bindings.spec_interval_ms.load(Ordering::Acquire) <= 20)
        .build();
    {
        let iv = Arc::clone(&bindings.spec_interval_ms);
        fps_row.connect_active_notify(move |row| {
            iv.store(if row.is_active() { 16 } else { 33 }, Ordering::Release);
        });
    }

    let grid_row = adw::SwitchRow::builder()
        .title("EQ Curve Grid Lines")
        .subtitle("Display decibel and frequency guide lines behind the response curve")
        .active(bindings.grid_lines_enabled.get())
        .build();
    {
        let cell = Rc::clone(&bindings.grid_lines_enabled);
        let on_grid = Rc::clone(&bindings.on_grid_toggled);
        grid_row.connect_active_notify(move |row| {
            let on = row.is_active();
            cell.set(on);
            on_grid(on);
        });
    }

    let ext_row = adw::SwitchRow::builder()
        .title("Extended Gain Range (-24 to +24 dB)")
        .subtitle("Expand band slider range beyond the standard -12 to +12 dB travel")
        .active(bindings.extended_range_enabled.get())
        .build();
    {
        let cell = Rc::clone(&bindings.extended_range_enabled);
        let on_ext = Rc::clone(&bindings.on_extended_range_toggled);
        ext_row.connect_active_notify(move |row| {
            let on = row.is_active();
            cell.set(on);
            on_ext(on);
        });
    }

    eq_group.add(&spec_row);
    eq_group.add(&fps_row);
    eq_group.add(&grid_row);
    eq_group.add(&ext_row);
    page.add(&eq_group);

    // =========================================================================
    // Group 3: Audio Engine & Startup
    // =========================================================================
    let engine_group = adw::PreferencesGroup::builder()
        .title("Audio Engine and Startup")
        .description("Control background PipeWire processing and session autostart.")
        .build();

    let bg_row = adw::SwitchRow::builder()
        .title("Keep Processing in Background")
        .subtitle("Continue audio equalization when the tunesEQ window is closed")
        .active(bindings.background_mode.load(Ordering::Acquire))
        .build();
    {
        let bg_flag = Arc::clone(&bindings.background_mode);
        let client = bindings.client.clone();
        let on_toast = Rc::clone(&bindings.on_toast);
        bg_row.connect_active_notify(move |row| {
            let on = row.is_active();
            bg_flag.store(on, Ordering::Release);
            let _ = client.send(&IpcRequest::SetBackgroundMode(on));
            on_toast(if on {
                "Audio processing will continue when window closes"
            } else {
                "Closing the window will also stop the audio engine"
            });
        });
    }

    let autostart_row = adw::SwitchRow::builder()
        .title("Start Audio Engine on Login")
        .subtitle("Manage XDG autostart entry to launch tuneseqd automatically at login")
        .active(bindings.autostart_enabled.get())
        .build();
    {
        let auto_cell = Rc::clone(&bindings.autostart_enabled);
        let client = bindings.client.clone();
        let on_toast = Rc::clone(&bindings.on_toast);
        autostart_row.connect_active_notify(move |row| {
            let on = row.is_active();
            auto_cell.set(on);
            match client.send(&IpcRequest::SetAutostart(on)) {
                Ok(IpcResponse::Ack) => on_toast(if on {
                    "Enabled login autostart for tuneseqd"
                } else {
                    "Disabled login autostart"
                }),
                Ok(IpcResponse::Error { message, .. }) => {
                    on_toast(&format!("Autostart update failed: {message}"));
                }
                _ => {}
            }
        });
    }

    engine_group.add(&bg_row);
    engine_group.add(&autostart_row);
    page.add(&engine_group);

    dialog.add(&page);
    dialog.present(Some(parent));
}

pub fn present_about_dialog(
    parent: &adw::ApplicationWindow,
    latest_status: &Rc<RefCell<Option<EngineStatus>>>,
) {
    let debug_info = build_about_debug_info(latest_status.borrow().as_ref());

    let about = adw::AboutDialog::builder()
        .application_name(APP_NAME)
        .application_icon(tunes_common::constants::APP_ID)
        .version(env!("CARGO_PKG_VERSION"))
        .developer_name(DEVELOPER_NAME)
        .developers(vec![DEVELOPER_NAME.to_string()])
        .designers(vec![DEVELOPER_NAME.to_string()])
        .copyright("Copyright (C) 2026 George Massawe")
        .website(WEBSITE_URL)
        .issue_url(ISSUES_URL)
        .license_type(gtk4::License::Gpl30)
        .comments("Native Linux desktop music equalizer.")
        .debug_info(&debug_info)
        .debug_info_filename("tuneseq-system-info.txt")
        .build();

    about.add_link("GitHub Repository", REPO_URL);
    about.add_link("Snap Store", SNAP_STORE_URL);
    about.add_legal_section(
        "Third-Party Trademarks",
        None,
        gtk4::License::Custom,
        Some(
            "Third-party brand and product names belong to their respective owners and are used solely for identification. tunesEQ is independent and not affiliated with or endorsed by them.",
        ),
    );

    about.present(Some(parent));
}

fn build_about_debug_info(status: Option<&EngineStatus>) -> String {
    let gtk_ver = format!(
        "{}.{}.{}",
        gtk4::major_version(),
        gtk4::minor_version(),
        gtk4::micro_version()
    );
    let adw_ver = format!(
        "{}.{}.{}",
        adw::major_version(),
        adw::minor_version(),
        adw::micro_version()
    );
    format_about_debug_info(status, &gtk_ver, &adw_ver)
}

fn format_about_debug_info(status: Option<&EngineStatus>, gtk_ver: &str, adw_ver: &str) -> String {
    let mut lines = vec![
        format!("Application: {} {}", APP_NAME, env!("CARGO_PKG_VERSION")),
        format!("Author: {}", DEVELOPER_NAME),
        format!("Website: {}", WEBSITE_URL),
        format!("Repository: {}", REPO_URL),
        format!("GTK Runtime: {}", gtk_ver),
        format!("Libadwaita Runtime: {}", adw_ver),
    ];

    if let Some(st) = status {
        lines.push(format!("Engine State: {:?}", st.state));
        lines.push(format!(
            "PipeWire: {}",
            st.pipewire_version.as_deref().unwrap_or("unknown")
        ));
        lines.push(format!(
            "Audio Format: {:.1} kHz, {} frames",
            f64::from(st.sample_rate_hz) / 1000.0,
            st.quantum_frames
        ));
        lines.push(format!(
            "Active Output: {}",
            st.active_output_device.as_deref().unwrap_or("none")
        ));
        lines.push(format!(
            "Active Preset: {}",
            st.active_preset.as_deref().unwrap_or("Custom")
        ));
    } else {
        lines.push("Engine State: Offline (tuneseqd unreachable)".to_string());
    }

    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn about_links_point_to_official_website_and_channels() {
        assert_eq!(WEBSITE_URL, "https://tuneseq.app");
        assert_eq!(REPO_URL, "https://github.com/gmassawe/tunes-eq");
        assert_eq!(ISSUES_URL, "https://github.com/gmassawe/tunes-eq/issues");
        assert_eq!(SNAP_STORE_URL, "https://snapcraft.io/tuneseq");
    }

    #[test]
    fn about_debug_info_includes_website_and_offline_status() {
        let info = format_about_debug_info(None, "4.14.5", "1.5.0");
        assert!(info.contains("Website: https://tuneseq.app"));
        assert!(info.contains("Repository: https://github.com/gmassawe/tunes-eq"));
        assert!(info.contains("GTK Runtime: 4.14.5"));
        assert!(info.contains("Libadwaita Runtime: 1.5.0"));
        assert!(info.contains("Engine State: Offline"));
    }
}
