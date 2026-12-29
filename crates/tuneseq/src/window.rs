//! Native GTK4 + Libadwaita Studio Console desktop window for tunesEQ.
//!
//! Layout architecture (see docs/ui-design.md and design-system/tuneseq/MASTER.md):
//! - Compact HeaderBar: brand identity, view switcher (Console / Presets / Devices),
//!   Target Output pill button, Master EQ Active/Bypass pill, and application menu.
//! - Console View (2-Row Modular Studio Grid):
//!   - Row 1 Left (~72%): Multi-Band EQ card (3-zone response curve + 12-band studio
//!     faders with cyan/amber/coral ring thumbs, or opt-in 32-band Parametric editor).
//!   - Row 1 Right (~28%): EQ Presets quick-select card (KRK, Yamaha, Mackie, Bose
//!     measurement-grounded speaker profiles, favorites, search, save/import).
//!   - Row 2 Full Width: Master Output card (interactive circular Preamp arc dial,
//!     Auto Headroom / Limiter tiles, 60 FPS Cairo stereo PPM meters, and EQ-matched
//!     segmented LED real-time RustFFT spectrum analyzer).
//! - Target Speaker & Audio Engine Configuration modal dialog.
//! - Dedicated full Presets and Devices management views + compact status footer.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::time::Duration;

use gtk4::gdk;
use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;
use gtk4::{
    Adjustment, Align, Box as GtkBox, Button, DropDown, Entry, GestureClick, Image, Label, ListBox,
    Orientation, Popover, Scale, ScrolledWindow, SearchEntry, Separator, SpinButton, Stack,
    StringList, ToggleButton, Viewport,
};
use libadwaita as adw;
use libadwaita::prelude::*;
use tunes_common::constants::{APP_NAME, DEFAULT_SAMPLE_RATE};
use tunes_common::device::AudioDeviceInfo;
use tunes_common::eq::EqConfig;
use tunes_common::ipc::{
    DeviceBindingInfo, EngineStatus, IpcRequest, IpcResponse, LiveTelemetry, PresetMeta,
    SpectrumFrame, SpectrumSource,
};
use tunes_common::paths::AppPaths;
use tunes_common::state::EngineState;

use crate::cli::CliTheme;
use crate::curve::{build_curve_canvas, CurveState};
use crate::dial::PreampDial;
use crate::ipc_client::IpcClient;
use crate::meters_view::{build_meters_canvas, StereoMetersState};
use crate::parametric::ParametricPanel;
use crate::settings_modal::{present_about_dialog, present_settings_dialog, SettingsBindings};
use crate::spectrum_view::{build_spectrum_canvas, SpectrumViewState};
use crate::target_modal::present_target_speaker_modal;
use crate::undo::UndoRedoStack;

const TOKENS_DARK_CSS: &str = include_str!("../../../resources/styles/tokens-dark.css");
const TOKENS_LIGHT_CSS: &str = include_str!("../../../resources/styles/tokens-light.css");
const COMPONENT_CSS: &str = include_str!("../../../resources/styles/tuneseq.css");

struct BandControl {
    column: GtkBox,
    scale: Scale,
    value_label: Label,
    toggle: ToggleButton,
}

/// Coalescing latest-wins EQ IPC sender backed by one persistent worker thread.
/// Eliminates OS thread-spawn storms and out-of-order IPC races during rapid slider drags.
#[derive(Clone)]
struct EqSender {
    slot: Arc<(Mutex<Option<EqConfig>>, Condvar)>,
}

impl EqSender {
    fn spawn(client: IpcClient) -> Self {
        let slot: Arc<(Mutex<Option<EqConfig>>, Condvar)> =
            Arc::new((Mutex::new(None), Condvar::new()));
        let slot_bg = Arc::clone(&slot);
        std::thread::Builder::new()
            .name("tuneseq-eq-ipc".to_string())
            .spawn(move || loop {
                let next_eq = {
                    let (lock, cvar) = &*slot_bg;
                    let Ok(mut guard) = lock.lock() else {
                        break;
                    };
                    while guard.is_none() {
                        match cvar.wait(guard) {
                            Ok(g) => guard = g,
                            Err(_) => return,
                        }
                    }
                    guard.take()
                };
                if let Some(eq) = next_eq {
                    let _ = client.send(&IpcRequest::SetEq(eq));
                }
            })
            .ok();
        Self { slot }
    }

    fn send_latest(&self, eq: EqConfig) {
        let (lock, cvar) = &*self.slot;
        if let Ok(mut guard) = lock.lock() {
            *guard = Some(eq);
            cvar.notify_one();
        }
    }
}

struct QuickPresetRow {
    name: String,
    default_icon: &'static str,
    button: Button,
    icon: Image,
}

#[derive(Clone, PartialEq)]
struct DevicesSignature {
    devices: Vec<AudioDeviceInfo>,
    bindings: Vec<DeviceBindingInfo>,
    active_node: Option<String>,
    follow_default: bool,
}

#[derive(Clone)]
struct SharedUi {
    client: IpcClient,
    eq_sender: EqSender,
    paths: AppPaths,
    eq_state: Rc<RefCell<EqConfig>>,
    latest_status: Rc<RefCell<Option<EngineStatus>>>,
    latest_devices: Rc<RefCell<Vec<AudioDeviceInfo>>>,
    last_devices_sig: Rc<RefCell<Option<DevicesSignature>>>,
    meters_state: Rc<RefCell<StereoMetersState>>,
    meters_area: gtk4::DrawingArea,
    undo: Rc<RefCell<UndoRedoStack<EqConfig>>>,
    curve_state: Rc<RefCell<CurveState>>,
    curve_area: gtk4::DrawingArea,
    spectrum_state: Rc<RefCell<SpectrumViewState>>,
    spectrum_area: gtk4::DrawingArea,
    suppress_signals: Rc<Cell<bool>>,
    master_power_btn: ToggleButton,
    eq_console_body: Stack,
    header_output_label: Label,
    preamp_dial: PreampDial,
    preamp_spin: SpinButton,
    auto_headroom_toggle: ToggleButton,
    headroom_sub_label: Label,
    limiter_toggle: ToggleButton,
    bands_box: GtkBox,
    db_axis_labels: Rc<Vec<Label>>,
    band_controls: Rc<RefCell<Vec<BandControl>>>,
    graphic_band_freqs: Rc<RefCell<Vec<f64>>>,
    extended_range_enabled: Rc<Cell<bool>>,
    parametric_panel: Rc<RefCell<Option<ParametricPanel>>>,
    all_presets: Rc<RefCell<Vec<PresetMeta>>>,
    quick_preset_list: GtkBox,
    quick_preset_rows: Rc<RefCell<Vec<QuickPresetRow>>>,
    quick_preset_search: SearchEntry,
    preset_list_box: ListBox,
    preset_search: SearchEntry,
    master_speaker_dd: DropDown,
    master_speaker_nodes: Rc<RefCell<Vec<Option<String>>>>,
    devices_group: adw::PreferencesGroup,
    device_rows: Rc<RefCell<Vec<adw::ActionRow>>>,
    follow_default_row: adw::SwitchRow,
    status_pill: Label,
    sample_rate_label: Label,
    output_device_label: Label,
    clip_badge: Label,
    clip_hold_ticks: Rc<Cell<u8>>,
    ab_button: Button,
    undo_button: Button,
    redo_button: Button,
    reset_button: Button,
    toast_overlay: adw::ToastOverlay,
}

impl SharedUi {
    fn sample_rate_hz(&self) -> u32 {
        self.curve_state.borrow().sample_rate_hz
    }

    fn send_eq_update(&self, eq: EqConfig, push_undo: bool) {
        if push_undo {
            self.undo.borrow_mut().push(eq.clone());
        }
        *self.eq_state.borrow_mut() = eq.clone();
        self.curve_state.borrow_mut().eq = eq.clone();
        self.curve_area.queue_draw();
        if self.spectrum_state.borrow_mut().sync_from_eq(&eq) {
            self.spectrum_area.queue_draw();
        }
        self.update_undo_buttons();
        self.eq_sender.send_latest(eq);
    }

    fn sync_power_indicators(&self, eq_active: bool) {
        self.master_power_btn.set_active(eq_active);
        self.master_power_btn.set_tooltip_text(Some(if eq_active {
            "Equalizer On - click to turn Off (Ctrl+B, 10 ms click-free crossfade)"
        } else {
            "Equalizer Off (Bypassed) - click to turn On (Ctrl+B)"
        }));
        if eq_active {
            self.eq_console_body.remove_css_class("eq-bypassed");
        } else {
            self.eq_console_body.add_css_class("eq-bypassed");
        }
        self.preamp_dial.set_bypassed(!eq_active);
    }

    fn set_eq_enabled(&self, eq_active: bool) {
        if self.latest_status.borrow().is_none() {
            if eq_active {
                if let Err(err) = self.client.try_spawn_daemon(&self.paths.runtime_dir, false) {
                    self.suppress_signals.set(true);
                    self.sync_power_indicators(false);
                    self.master_power_btn.set_tooltip_text(Some(
                        "Engine Offline - click to start tuneseqd and enable equalizer",
                    ));
                    self.suppress_signals.set(false);
                    self.show_toast(&format!("Engine offline: {err}"));
                    return;
                }
            } else {
                self.suppress_signals.set(true);
                self.sync_power_indicators(false);
                self.master_power_btn.set_tooltip_text(Some(
                    "Engine Offline - click to start tuneseqd and enable equalizer",
                ));
                self.suppress_signals.set(false);
                return;
            }
        }
        self.suppress_signals.set(true);
        self.sync_power_indicators(eq_active);
        self.suppress_signals.set(false);
        let mut eq = self.eq_state.borrow().clone();
        eq.bypass = !eq_active;
        self.send_eq_update(eq, true);
    }

    fn rebuild_graphic_faders_if_needed(&self, eq: &EqConfig) {
        let target_freqs: Vec<f64> = eq.bands_left.iter().map(|b| b.frequency_hz).collect();
        let unchanged = {
            let cur = self.graphic_band_freqs.borrow();
            cur.len() == target_freqs.len()
                && cur
                    .iter()
                    .zip(target_freqs.iter())
                    .all(|(a, b)| (a - b).abs() < 0.5)
                && !self.band_controls.borrow().is_empty()
        };
        if unchanged {
            return;
        }

        while let Some(child) = self.bands_box.first_child() {
            self.bands_box.remove(&child);
        }

        let compact = target_freqs.len() > 16;
        self.bands_box.set_homogeneous(!compact);
        let limit = eq.max_gain_limit_db();
        let mut new_controls = Vec::with_capacity(target_freqs.len());

        for (idx, band) in eq.bands_left.iter().enumerate() {
            let freq_text = format_freq_short(band.frequency_hz);
            let (zone_slider_cls, zone_text_cls) = freq_zone_classes(band.frequency_hz);

            let col = GtkBox::new(Orientation::Vertical, 3);
            col.add_css_class("eq-band-column");
            if compact {
                col.set_width_request(38);
            } else {
                col.set_hexpand(true);
            }
            if !band.enabled {
                col.add_css_class("band-disabled");
            }

            let value_label = Label::builder()
                .label(format_gain_short(band.gain_db))
                .width_chars(5)
                .xalign(0.5)
                .halign(Align::Center)
                .css_classes(["eq-gain-value"])
                .build();

            let scale_adj = Adjustment::new(band.gain_db, -limit, limit, 0.1, 1.0, 0.0);
            let scale = Scale::builder()
                .orientation(Orientation::Vertical)
                .inverted(true)
                .adjustment(&scale_adj)
                .draw_value(false)
                .vexpand(true)
                .halign(Align::Center)
                .css_classes(["studio-fader", zone_slider_cls])
                .build();
            scale.add_mark(0.0, gtk4::PositionType::Right, None);
            scale.update_property(&[gtk4::accessible::Property::Label(&format!(
                "{freq_text} Hz band gain in decibels"
            ))]);

            let freq_lbl = Label::builder()
                .label(&freq_text)
                .halign(Align::Center)
                .css_classes(["eq-freq-label", zone_text_cls])
                .build();

            let toggle = ToggleButton::builder()
                .label("On")
                .active(band.enabled)
                .halign(Align::Center)
                .tooltip_text(format!("Enable or bypass {freq_text} Hz band"))
                .css_classes(["band-dot-toggle"])
                .build();
            toggle.update_property(&[gtk4::accessible::Property::Label(&format!(
                "Enable {freq_text} Hz band"
            ))]);

            // Wire fader value change, double-click reset, and per-band bypass.
            {
                let ui_c = self.clone();
                let val_lbl = value_label.clone();
                scale.connect_value_changed(move |sc| {
                    if ui_c.suppress_signals.get() {
                        return;
                    }
                    let val = (sc.value() * 10.0).round() / 10.0;
                    val_lbl.set_text(&format_gain_short(val));
                    let mut eq = ui_c.eq_state.borrow().clone();
                    if let Some(b) = eq.bands_left.get_mut(idx) {
                        b.gain_db = val;
                    }
                    if eq.channel_linked {
                        if let Some(b) = eq.bands_right.get_mut(idx) {
                            b.gain_db = val;
                        }
                    }
                    ui_c.send_eq_update(eq, false);
                });
            }
            {
                let click = GestureClick::new();
                let scale_c = scale.clone();
                let ui_c = self.clone();
                click.connect_pressed(move |_, n_press, _, _| {
                    if n_press == 2 {
                        scale_c.set_value(0.0);
                        let eq = ui_c.eq_state.borrow().clone();
                        ui_c.undo.borrow_mut().push(eq);
                        ui_c.update_undo_buttons();
                    }
                });
                scale.add_controller(click);
            }
            {
                let ui_c = self.clone();
                let col_c = col.clone();
                toggle.connect_toggled(move |btn| {
                    if ui_c.suppress_signals.get() {
                        return;
                    }
                    let enabled = btn.is_active();
                    if enabled {
                        col_c.remove_css_class("band-disabled");
                    } else {
                        col_c.add_css_class("band-disabled");
                    }
                    let mut eq = ui_c.eq_state.borrow().clone();
                    if let Some(b) = eq.bands_left.get_mut(idx) {
                        b.enabled = enabled;
                    }
                    if eq.channel_linked {
                        if let Some(b) = eq.bands_right.get_mut(idx) {
                            b.enabled = enabled;
                        }
                    }
                    ui_c.send_eq_update(eq, true);
                });
            }

            col.append(&value_label);
            col.append(&scale);
            col.append(&freq_lbl);
            col.append(&toggle);
            self.bands_box.append(&col);

            new_controls.push(BandControl {
                column: col,
                scale,
                value_label,
                toggle,
            });
        }

        *self.graphic_band_freqs.borrow_mut() = target_freqs;
        *self.band_controls.borrow_mut() = new_controls;
    }

    fn apply_eq_to_widgets(&self, eq: &EqConfig, sample_rate_hz: u32, recommended_headroom: f64) {
        self.suppress_signals.set(true);

        // Keep shared eq_state synchronized BEFORE syncing ParametricPanel so mode/band/undo
        // operations always read the updated EqConfig rather than stale state.
        *self.eq_state.borrow_mut() = eq.clone();
        self.extended_range_enabled.set(eq.extended_gain_range);

        let eq_active = !eq.bypass;
        self.sync_power_indicators(eq_active);

        let axis_ticks: &[&str; 5] = if eq.extended_gain_range {
            &["+24", "+12", "0", "-12", "-24"]
        } else {
            &["+12", "+6", "0", "-6", "-12"]
        };
        for (lbl, txt) in self.db_axis_labels.iter().zip(axis_ticks.iter()) {
            if lbl.text().as_str() != *txt {
                lbl.set_text(txt);
            }
        }

        self.preamp_dial.set_value(eq.preamp_db);
        self.preamp_spin.set_value(eq.preamp_db);
        self.auto_headroom_toggle.set_active(eq.auto_headroom);
        self.limiter_toggle.set_active(eq.limiter_enabled);
        self.headroom_sub_label
            .set_text(&format!("Rec {:+.1} dB", recommended_headroom));

        self.rebuild_graphic_faders_if_needed(eq);

        let limit = eq.max_gain_limit_db();
        let controls = self.band_controls.borrow();
        for (idx, ctrl) in controls.iter().enumerate() {
            if let Some(band) = eq.bands_left.get(idx) {
                ctrl.scale.set_range(-limit, limit);
                ctrl.scale.set_value(band.gain_db);
                ctrl.value_label.set_text(&format_gain_short(band.gain_db));
                ctrl.toggle.set_active(band.enabled);
                if band.enabled {
                    ctrl.column.remove_css_class("band-disabled");
                } else {
                    ctrl.column.add_css_class("band-disabled");
                }
            }
        }
        drop(controls);

        {
            let mut cs = self.curve_state.borrow_mut();
            cs.eq = eq.clone();
            cs.sample_rate_hz = sample_rate_hz;
        }
        let panel_opt = self.parametric_panel.borrow().clone();
        if let Some(panel) = panel_opt {
            if self.eq_console_body.visible_child_name().as_deref() == Some("parametric") {
                panel.sync_from_eq(sample_rate_hz);
            } else {
                panel.mark_dirty(sample_rate_hz);
            }
        }
        if self.spectrum_state.borrow_mut().sync_from_eq(eq) {
            self.spectrum_area.queue_draw();
        }
        self.curve_area.queue_draw();

        self.suppress_signals.set(false);
    }

    fn update_undo_buttons(&self) {
        let stack = self.undo.borrow();
        let can_undo = stack.can_undo();
        let can_redo = stack.can_redo();
        if self.undo_button.is_sensitive() != can_undo {
            self.undo_button.set_sensitive(can_undo);
        }
        if self.redo_button.is_sensitive() != can_redo {
            self.redo_button.set_sensitive(can_redo);
        }
    }

    fn apply_live_telemetry(&self, telem: LiveTelemetry) {
        let prev_bypass = self.eq_state.borrow().bypass;
        let prev_preset = self
            .latest_status
            .borrow()
            .as_ref()
            .and_then(|s| s.active_preset.clone());
        let mut status = self.latest_status.borrow().clone().unwrap_or_else(|| {
            let eq = self.eq_state.borrow().clone();
            EngineStatus {
                protocol_version: tunes_common::ipc::IPC_PROTOCOL_VERSION,
                app_version: env!("CARGO_PKG_VERSION").to_string(),
                state: telem.state,
                pipewire_version: None,
                sample_rate_hz: telem.sample_rate_hz,
                quantum_frames: telem.quantum_frames,
                bypass: telem.bypass,
                active_output_device: telem.active_output_device.clone(),
                follow_default_output: telem.follow_default_output,
                active_preset: telem.active_preset.clone(),
                ab_slot: telem.ab_slot.clone(),
                recommended_headroom_db: telem.recommended_headroom_db,
                safe_mode: false,
                background_mode: true,
                reconnect_count: 0,
                eq,
                meters: telem.meters.clone(),
            }
        });
        status.state = telem.state;
        status.sample_rate_hz = telem.sample_rate_hz;
        status.quantum_frames = telem.quantum_frames;
        status.bypass = telem.bypass;
        status.active_output_device = telem.active_output_device;
        status.follow_default_output = telem.follow_default_output;
        status.active_preset = telem.active_preset;
        status.ab_slot = telem.ab_slot;
        status.recommended_headroom_db = telem.recommended_headroom_db;
        status.meters = telem.meters;

        // If an external CLI command loaded a different preset while the GUI is open,
        // pull the full EngineStatus so faders, curve, and spectrum immediately reflect it.
        if prev_preset.is_some() && status.active_preset != prev_preset {
            if let Ok(IpcResponse::Status(full)) = self.client.send(&IpcRequest::GetStatus) {
                self.apply_engine_status(*full, true);
                if let Some(frame) = telem.spectrum {
                    self.spectrum_state.borrow_mut().ingest_frame(&frame);
                }
                return;
            }
        }

        // Reflect external CLI bypass changes (e.g. `tuneseq --disable` / `--enable`) immediately.
        if prev_bypass != status.bypass {
            self.eq_state.borrow_mut().bypass = status.bypass;
            self.curve_state.borrow_mut().eq.bypass = status.bypass;
            self.suppress_signals.set(true);
            self.sync_power_indicators(!status.bypass);
            self.suppress_signals.set(false);
            self.curve_area.queue_draw();
        }

        self.apply_engine_status(status, false);
        if let Some(frame) = telem.spectrum {
            self.spectrum_state.borrow_mut().ingest_frame(&frame);
        }
    }

    fn apply_engine_status(&self, status: EngineStatus, sync_controls: bool) {
        let prev = self.latest_status.borrow().clone();
        *self.latest_status.borrow_mut() = Some(status.clone());

        // Always ingest live peak meters into smooth 60 FPS Cairo PPM ballistics (zero layout churn).
        self.meters_state.borrow_mut().ingest(
            status.meters.input_peak_left,
            status.meters.input_peak_right,
            status.meters.output_peak_left,
            status.meters.output_peak_right,
        );

        let state_changed = prev.as_ref().is_none_or(|p| p.state != status.state);
        if state_changed {
            self.status_pill.remove_css_class("status-processing");
            self.status_pill.remove_css_class("status-bypassed");
            self.status_pill.remove_css_class("status-error");

            let (pill_text, pill_class) = match status.state {
                EngineState::Processing => ("Active", "status-processing"),
                EngineState::Bypassed => ("Bypassed", "status-bypassed"),
                EngineState::DeviceUnavailable => ("No Output", "status-error"),
                EngineState::Reconnecting | EngineState::Recovering => {
                    ("Reconnecting", "status-bypassed")
                }
                EngineState::Failed => ("Error", "status-error"),
                EngineState::Ready | EngineState::Connecting | EngineState::Initializing => {
                    ("Ready", "status-processing")
                }
                EngineState::ShuttingDown => ("Stopping", "status-bypassed"),
            };
            self.status_pill.set_text(pill_text);
            self.status_pill.add_css_class(pill_class);
        }

        if prev.as_ref().is_none_or(|p| {
            p.sample_rate_hz != status.sample_rate_hz || p.quantum_frames != status.quantum_frames
        }) {
            if status.quantum_frames > 0 {
                self.sample_rate_label.set_text(&format!(
                    "{:.1} kHz | {} f",
                    f64::from(status.sample_rate_hz) / 1000.0,
                    status.quantum_frames
                ));
            } else {
                self.sample_rate_label.set_text(&format!(
                    "{:.1} kHz",
                    f64::from(status.sample_rate_hz) / 1000.0
                ));
            }
        }

        if prev
            .as_ref()
            .is_none_or(|p| p.active_output_device != status.active_output_device)
        {
            let out_display = self.friendly_output_name(status.active_output_device.as_deref());
            self.output_device_label
                .set_text(&format!("Output: {out_display}"));
            self.header_output_label.set_text(&out_display);
        }

        if prev.as_ref().is_none_or(|p| p.ab_slot != status.ab_slot) {
            self.ab_button
                .set_label(&format!("A/B ({})", status.ab_slot));
        }

        if prev.as_ref().is_none_or(|p| {
            (p.recommended_headroom_db - status.recommended_headroom_db).abs() >= 0.05
        }) {
            self.headroom_sub_label
                .set_text(&format!("Rec {:+.1} dB", status.recommended_headroom_db));
        }

        let clip_active = status.meters.output_clipping || status.meters.input_clipping;
        if clip_active {
            // Keep clip badge calmly lit for ~1.25 s (75 frames @ 60 Hz) using CSS opacity only
            // so the footer never changes height or shifts cards above it.
            self.clip_hold_ticks.set(75);
            self.clip_badge.remove_css_class("clip-hidden");
            let label_txt = format!("CLIP ({})", status.meters.clipped_samples);
            if self.clip_badge.text().as_str() != label_txt {
                self.clip_badge.set_text(&label_txt);
            }
        }

        if prev
            .as_ref()
            .is_none_or(|p| p.follow_default_output != status.follow_default_output)
        {
            self.suppress_signals.set(true);
            self.follow_default_row
                .set_active(status.follow_default_output);
            self.suppress_signals.set(false);
        }

        if sync_controls
            || prev
                .as_ref()
                .is_none_or(|p| p.active_preset != status.active_preset)
        {
            self.update_active_preset_highlight(status.active_preset.as_deref());
        }

        if sync_controls {
            *self.eq_state.borrow_mut() = status.eq.clone();
            self.undo.borrow_mut().sync_external(status.eq.clone());
            self.apply_eq_to_widgets(
                &status.eq,
                status.sample_rate_hz,
                status.recommended_headroom_db,
            );
            self.update_undo_buttons();
        } else if prev
            .as_ref()
            .is_none_or(|p| p.eq.bypass != status.eq.bypass)
        {
            self.suppress_signals.set(true);
            self.sync_power_indicators(!status.eq.bypass);
            self.suppress_signals.set(false);
        }
    }

    fn update_active_preset_highlight(&self, active_preset: Option<&str>) {
        let active_name = active_preset.unwrap_or("Flat");
        for row in self.quick_preset_rows.borrow().iter() {
            let is_active = row.name == active_name;
            if is_active {
                row.button.add_css_class("preset-active");
                row.icon.set_icon_name(Some("emblem-ok-symbolic"));
                row.icon.add_css_class("status-ok-icon");
            } else {
                row.button.remove_css_class("preset-active");
                row.icon.set_icon_name(Some(row.default_icon));
                row.icon.remove_css_class("status-ok-icon");
            }
        }
    }

    fn friendly_output_name(&self, active_node: Option<&str>) -> String {
        let Some(node) = active_node else {
            return "System Default".to_string();
        };
        if let Some(dev) = self
            .latest_devices
            .borrow()
            .iter()
            .find(|d| d.node_name == node)
        {
            return dev.description.clone();
        }
        node.to_string()
    }

    fn apply_offline_status(&self) {
        *self.latest_status.borrow_mut() = None;
        self.status_pill.remove_css_class("status-processing");
        self.status_pill.remove_css_class("status-bypassed");
        self.status_pill.add_css_class("status-error");
        self.status_pill.set_text("Engine Offline");
        self.output_device_label
            .set_text("tuneseqd not running - click Target Output to reconnect");
        self.header_output_label.set_text("Engine Offline");
        self.suppress_signals.set(true);
        self.sync_power_indicators(false);
        self.master_power_btn.set_tooltip_text(Some(
            "Engine Offline - click to start tuneseqd and enable equalizer",
        ));
        self.suppress_signals.set(false);
    }

    fn refresh_presets_ui(&self, presets: Vec<PresetMeta>) {
        if *self.all_presets.borrow() == presets && !self.quick_preset_rows.borrow().is_empty() {
            return;
        }
        *self.all_presets.borrow_mut() = presets;
        self.rebuild_quick_preset_list();
        self.rebuild_full_preset_list();
    }

    fn rebuild_quick_preset_list(&self) {
        self.quick_preset_rows.borrow_mut().clear();
        while let Some(child) = self.quick_preset_list.first_child() {
            self.quick_preset_list.remove(&child);
        }

        let query = self.quick_preset_search.text().trim().to_ascii_lowercase();
        let active_name = self
            .latest_status
            .borrow()
            .as_ref()
            .and_then(|s| s.active_preset.clone())
            .unwrap_or_else(|| "Flat".to_string());

        let mut ordered: Vec<PresetMeta> = self
            .all_presets
            .borrow()
            .iter()
            .filter(|p| {
                query.is_empty()
                    || p.name.to_ascii_lowercase().contains(&query)
                    || p.category.to_ascii_lowercase().contains(&query)
            })
            .cloned()
            .collect();

        // Sort priority: Favorites -> Speakers & Monitors -> Flat -> Everything else
        ordered.sort_by_key(|p| {
            let tier = if p.is_favorite {
                0
            } else if p.category == "Speakers & Monitors" {
                1
            } else if p.name == "Flat" {
                2
            } else if !p.is_factory {
                3
            } else {
                4
            };
            (tier, p.name.clone())
        });

        for p in ordered {
            let is_active = p.name == active_name;
            let btn = Button::builder()
                .css_classes(if is_active {
                    vec!["preset-card-btn", "preset-active"]
                } else {
                    vec!["preset-card-btn"]
                })
                .hexpand(true)
                .build();

            let row_box = GtkBox::new(Orientation::Horizontal, 8);
            row_box.set_valign(Align::Center);

            let default_icon = if p.category == "Speakers & Monitors" {
                "audio-speakers-symbolic"
            } else if p.is_favorite {
                "starred-symbolic"
            } else {
                "multimedia-volume-control-symbolic"
            };
            let icon_name = if is_active {
                "emblem-ok-symbolic"
            } else {
                default_icon
            };
            let lead_icon = Image::from_icon_name(icon_name);
            if is_active {
                lead_icon.add_css_class("status-ok-icon");
            }
            lead_icon.set_valign(Align::Center);

            let text_col = GtkBox::new(Orientation::Vertical, 1);
            text_col.set_hexpand(true);
            let title_lbl = Label::builder()
                .label(&p.name)
                .halign(Align::Start)
                .ellipsize(gtk4::pango::EllipsizeMode::End)
                .css_classes(["preset-card-title"])
                .build();
            let sub_lbl = Label::builder()
                .label(&p.category)
                .halign(Align::Start)
                .ellipsize(gtk4::pango::EllipsizeMode::End)
                .css_classes(["preset-card-meta"])
                .build();
            text_col.append(&title_lbl);
            text_col.append(&sub_lbl);

            row_box.append(&lead_icon);
            row_box.append(&text_col);
            btn.set_child(Some(&row_box));

            let ui = self.clone();
            let name = p.name.clone();
            btn.connect_clicked(move |_| {
                if let Ok(IpcResponse::Status(st)) =
                    ui.client.send(&IpcRequest::LoadPreset(name.clone()))
                {
                    ui.apply_engine_status(*st, true);
                    ui.show_toast(&format!("Loaded preset '{name}'"));
                }
            });

            self.quick_preset_rows.borrow_mut().push(QuickPresetRow {
                name: p.name,
                default_icon,
                button: btn.clone(),
                icon: lead_icon,
            });
            self.quick_preset_list.append(&btn);
        }
    }

    fn rebuild_full_preset_list(&self) {
        while let Some(child) = self.preset_list_box.first_child() {
            self.preset_list_box.remove(&child);
        }
        let query = self.preset_search.text().trim().to_ascii_lowercase();
        let presets = self.all_presets.borrow().clone();

        for p in presets.iter() {
            if !query.is_empty()
                && !p.name.to_ascii_lowercase().contains(&query)
                && !p.category.to_ascii_lowercase().contains(&query)
                && !p.description.to_ascii_lowercase().contains(&query)
            {
                continue;
            }

            let row = adw::ActionRow::builder()
                .title(glib::markup_escape_text(&p.name))
                .subtitle(glib::markup_escape_text(&format!(
                    "{} - {}",
                    p.category, p.description
                )))
                .activatable(true)
                .build();

            let fav_btn = Button::builder()
                .icon_name(if p.is_favorite {
                    "starred-symbolic"
                } else {
                    "non-starred-symbolic"
                })
                .valign(Align::Center)
                .tooltip_text("Toggle favorite")
                .css_classes(["flat"])
                .build();
            fav_btn.update_property(&[gtk4::accessible::Property::Label(&format!(
                "Toggle favorite for {}",
                p.name
            ))]);
            {
                let ui = self.clone();
                let name = p.name.clone();
                fav_btn.connect_clicked(move |_| {
                    if ui
                        .client
                        .send(&IpcRequest::ToggleFavoritePreset(name.clone()))
                        .is_ok()
                    {
                        if let Ok(IpcResponse::Presets(list)) =
                            ui.client.send(&IpcRequest::ListPresets { query: None })
                        {
                            ui.refresh_presets_ui(list);
                        }
                    }
                });
            }

            let apply_btn = Button::builder()
                .label("Apply")
                .valign(Align::Center)
                .css_classes(["header-pill"])
                .build();
            {
                let ui = self.clone();
                let name = p.name.clone();
                apply_btn.connect_clicked(move |_| {
                    if let Ok(IpcResponse::Status(st)) =
                        ui.client.send(&IpcRequest::LoadPreset(name.clone()))
                    {
                        ui.apply_engine_status(*st, true);
                        ui.show_toast(&format!("Loaded preset '{name}'"));
                    }
                });
            }

            row.add_suffix(&fav_btn);
            row.add_suffix(&apply_btn);

            if !p.is_factory {
                let del_btn = Button::builder()
                    .icon_name("user-trash-symbolic")
                    .valign(Align::Center)
                    .tooltip_text("Delete custom preset")
                    .css_classes(["flat", "destructive-action"])
                    .build();
                del_btn.update_property(&[gtk4::accessible::Property::Label(&format!(
                    "Delete custom preset {}",
                    p.name
                ))]);
                let ui = self.clone();
                let name = p.name.clone();
                del_btn.connect_clicked(move |_| {
                    if ui
                        .client
                        .send(&IpcRequest::DeletePreset(name.clone()))
                        .is_ok()
                    {
                        ui.show_toast(&format!("Deleted preset '{name}'"));
                        if let Ok(IpcResponse::Presets(list)) =
                            ui.client.send(&IpcRequest::ListPresets { query: None })
                        {
                            ui.refresh_presets_ui(list);
                        }
                    }
                });
                row.add_suffix(&del_btn);
            } else {
                let dup_btn = Button::builder()
                    .icon_name("edit-copy-symbolic")
                    .valign(Align::Center)
                    .tooltip_text("Duplicate factory preset as custom copy")
                    .css_classes(["flat"])
                    .build();
                dup_btn.update_property(&[gtk4::accessible::Property::Label(&format!(
                    "Duplicate {} as custom preset",
                    p.name
                ))]);
                let ui = self.clone();
                let name = p.name.clone();
                dup_btn.connect_clicked(move |_| {
                    let copy_name = format!("{name} (Custom)");
                    if ui
                        .client
                        .send(&IpcRequest::DuplicatePreset {
                            source_name: name.clone(),
                            new_name: copy_name.clone(),
                        })
                        .is_ok()
                    {
                        ui.show_toast(&format!("Created custom copy '{copy_name}'"));
                        if let Ok(IpcResponse::Presets(list)) =
                            ui.client.send(&IpcRequest::ListPresets { query: None })
                        {
                            ui.refresh_presets_ui(list);
                        }
                    }
                });
                row.add_suffix(&dup_btn);
            }

            {
                let ui = self.clone();
                let name = p.name.clone();
                row.connect_activated(move |_| {
                    if let Ok(IpcResponse::Status(st)) =
                        ui.client.send(&IpcRequest::LoadPreset(name.clone()))
                    {
                        ui.apply_engine_status(*st, true);
                        ui.show_toast(&format!("Loaded preset '{name}'"));
                    }
                });
            }

            self.preset_list_box.append(&row);
        }
    }

    fn refresh_devices_ui(
        &self,
        devices: Vec<AudioDeviceInfo>,
        bindings: Vec<DeviceBindingInfo>,
        active_node: Option<&str>,
    ) {
        let follow_default = self
            .latest_status
            .borrow()
            .as_ref()
            .is_none_or(|s| s.follow_default_output);
        let sig = DevicesSignature {
            devices: devices.clone(),
            bindings: bindings.clone(),
            active_node: active_node.map(str::to_string),
            follow_default,
        };
        if self.last_devices_sig.borrow().as_ref() == Some(&sig) {
            return;
        }
        *self.last_devices_sig.borrow_mut() = Some(sig);
        *self.latest_devices.borrow_mut() = devices.clone();

        // Update Master Output quick target speaker dropdown cleanly.
        self.suppress_signals.set(true);
        let mut dd_labels: Vec<String> = vec!["System Default".to_string()];
        let mut dd_nodes: Vec<Option<String>> = vec![None];
        let mut selected_idx = 0u32;

        for dev in &devices {
            dd_labels.push(dev.description.clone());
            if !follow_default && active_node == Some(dev.node_name.as_str()) {
                selected_idx = dd_nodes.len() as u32;
            }
            dd_nodes.push(Some(dev.node_name.clone()));
        }
        let label_refs: Vec<&str> = dd_labels.iter().map(String::as_str).collect();
        self.master_speaker_dd
            .set_model(Some(&StringList::new(&label_refs)));
        self.master_speaker_dd.set_selected(selected_idx);
        *self.master_speaker_nodes.borrow_mut() = dd_nodes;
        self.suppress_signals.set(false);

        // Update Devices full management view.
        {
            let mut rows = self.device_rows.borrow_mut();
            for row in rows.drain(..) {
                self.devices_group.remove(&row);
            }
        }

        if devices.is_empty() {
            let empty_row = adw::ActionRow::builder()
                .title("No eligible output devices detected")
                .subtitle("Ensure PipeWire and tuneseqd are running")
                .build();
            self.devices_group.add(&empty_row);
            self.device_rows.borrow_mut().push(empty_row);
            return;
        }

        let mut preset_options: Vec<String> = vec!["No Auto-Preset".to_string()];
        let all_presets_snapshot = self.all_presets.borrow().clone();
        for p in &all_presets_snapshot {
            preset_options.push(p.name.clone());
        }

        for dev in devices {
            let is_active = active_node == Some(dev.node_name.as_str());
            let dev_key = dev.stable_key();
            let bound_preset = bindings
                .iter()
                .find(|b| b.device_key == dev_key || b.device_key == dev.node_name)
                .map(|b| b.preset_name.clone());

            let mut sub = dev.node_name.clone();
            if dev.is_default {
                sub.push_str("  [System Default]");
            }
            if is_active {
                sub.push_str("  [Active Output]");
            }

            let row = adw::ActionRow::builder()
                .title(glib::markup_escape_text(&dev.description))
                .subtitle(glib::markup_escape_text(&sub))
                .build();

            let str_refs: Vec<&str> = preset_options.iter().map(String::as_str).collect();
            let preset_dd = DropDown::builder()
                .model(&StringList::new(&str_refs))
                .valign(Align::Center)
                .tooltip_text("Auto-load preset when this output device becomes active")
                .build();
            if let Some(ref bp) = bound_preset {
                if let Some(pos) = preset_options.iter().position(|n| n == bp) {
                    preset_dd.set_selected(pos as u32);
                }
            }
            {
                let ui = self.clone();
                let key = dev_key.clone();
                let desc = dev.description.clone();
                let opts = preset_options.clone();
                preset_dd.connect_selected_notify(move |dd| {
                    let idx = dd.selected() as usize;
                    if idx == 0 {
                        let _ = ui.client.send(&IpcRequest::UnbindDevicePreset {
                            device_key: key.clone(),
                        });
                    } else if let Some(pname) = opts.get(idx) {
                        if ui
                            .client
                            .send(&IpcRequest::BindDevicePreset {
                                device_key: key.clone(),
                                device_description: desc.clone(),
                                preset_name: pname.clone(),
                                volume_compensation_db: 0.0,
                            })
                            .is_ok()
                        {
                            ui.show_toast(&format!("Bound '{pname}' to {desc}"));
                        }
                    }
                });
            }

            let select_btn = Button::builder()
                .label(if is_active { "Active" } else { "Use Output" })
                .sensitive(!is_active)
                .valign(Align::Center)
                .css_classes(["header-pill"])
                .build();
            {
                let ui = self.clone();
                let node_name = dev.node_name.clone();
                select_btn.connect_clicked(move |_| {
                    if ui
                        .client
                        .send(&IpcRequest::SelectOutputDevice {
                            node_name: Some(node_name.clone()),
                        })
                        .is_ok()
                    {
                        ui.show_toast(&format!("Switched output to {node_name}"));
                    }
                });
            }

            row.add_suffix(&preset_dd);
            row.add_suffix(&select_btn);
            self.devices_group.add(&row);
            self.device_rows.borrow_mut().push(row);
        }
    }

    fn show_toast(&self, text: &str) {
        self.toast_overlay.add_toast(adw::Toast::new(text));
    }
}

fn gui_application_flags(screenshot_mode: bool, in_snap: bool) -> gio::ApplicationFlags {
    // Under Snap strict confinement, requesting the well-known session D-Bus
    // name `io.github.tuneseq` is denied by AppArmor unless a store-approved
    // `dbus` slot declaration is granted. Use NON_UNIQUE inside Snap so GTK
    // skips D-Bus name ownership while keeping APP_ID for icon/window matching.
    if screenshot_mode || in_snap {
        gio::ApplicationFlags::NON_UNIQUE
    } else {
        gio::ApplicationFlags::FLAGS_NONE
    }
}

#[allow(clippy::too_many_arguments)]
pub fn run_gui(
    client: IpcClient,
    paths: AppPaths,
    safe_mode: bool,
    initial_theme: CliTheme,
    width: i32,
    height: i32,
    initial_view: String,
    initial_advanced: bool,
    screenshot_path: Option<PathBuf>,
) -> glib::ExitCode {
    let app_flags = gui_application_flags(
        screenshot_path.is_some(),
        std::env::var_os("SNAP").is_some(),
    );
    let app = adw::Application::builder()
        .application_id(tunes_common::constants::APP_ID)
        .flags(app_flags)
        .build();

    app.connect_activate(move |app| {
        if screenshot_path.is_none() {
            if let Some(existing) = app.active_window() {
                existing.present();
                return;
            }
        }

        apply_theme(initial_theme);
        install_theme_css();

        if screenshot_path.is_none() && !client.is_daemon_reachable() {
            let _ = client.try_spawn_daemon(&paths.runtime_dir, safe_mode);
        }

        let (window, toolbar_view) = build_main_window(
            app,
            client.clone(),
            paths.clone(),
            initial_theme,
            width,
            height,
            &initial_view,
            initial_advanced,
        );
        window.present();

        if let Some(ref out_png) = screenshot_path {
            let win_clone = window.clone();
            let tv_clone = toolbar_view.clone();
            let app_clone = app.clone();
            let path = out_png.clone();
            glib::timeout_add_local_once(Duration::from_millis(650), move || {
                if let Err(err) = capture_window_png(&win_clone, &tv_clone, width, height, &path) {
                    eprintln!("screenshot capture failed: {err}");
                }
                win_clone.close();
                app_clone.quit();
            });
        }
    });

    app.run_with_args::<&str>(&[])
}

fn install_theme_css() {
    let Some(display) = gdk::Display::default() else {
        return;
    };

    // Ensure local icons are discoverable when running directly from a source checkout.
    let local_icons = PathBuf::from("resources/icons");
    if local_icons.is_dir() {
        gtk4::IconTheme::for_display(&display).add_search_path(&local_icons);
    }

    let token_provider = gtk4::CssProvider::new();
    let comp_provider = gtk4::CssProvider::new();
    comp_provider.load_from_string(COMPONENT_CSS);

    let sm = adw::StyleManager::default();
    let load_tokens = {
        let tp = token_provider.clone();
        move |mgr: &adw::StyleManager| {
            let css = if mgr.is_dark() {
                TOKENS_DARK_CSS
            } else {
                TOKENS_LIGHT_CSS
            };
            tp.load_from_string(css);
        }
    };
    load_tokens(&sm);

    gtk4::style_context_add_provider_for_display(
        &display,
        &token_provider,
        gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
    gtk4::style_context_add_provider_for_display(
        &display,
        &comp_provider,
        gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION + 1,
    );

    sm.connect_dark_notify(move |mgr| {
        load_tokens(mgr);
    });
}

fn apply_theme(theme: CliTheme) {
    let sm = adw::StyleManager::default();
    match theme {
        CliTheme::System => sm.set_color_scheme(adw::ColorScheme::Default),
        CliTheme::Light => sm.set_color_scheme(adw::ColorScheme::ForceLight),
        CliTheme::Dark => sm.set_color_scheme(adw::ColorScheme::ForceDark),
    }
}

fn build_module_badge(icon_name: &str, color_class: &str) -> gtk4::CenterBox {
    let badge = gtk4::CenterBox::new();
    badge.add_css_class("module-badge");
    badge.add_css_class(color_class);
    badge.set_size_request(28, 28);
    badge.set_hexpand(false);
    badge.set_vexpand(false);
    badge.set_halign(Align::Center);
    badge.set_valign(Align::Center);
    let icon = Image::from_icon_name(icon_name);
    icon.set_pixel_size(16);
    icon.set_halign(Align::Center);
    icon.set_valign(Align::Center);
    badge.set_center_widget(Some(&icon));
    badge
}

fn build_menu_item(
    icon_name: &str,
    label: &str,
    shortcut: Option<&str>,
    destructive: bool,
) -> Button {
    let btn = Button::builder()
        .css_classes(if destructive {
            vec!["menu-item-btn", "menu-item-destructive"]
        } else {
            vec!["menu-item-btn"]
        })
        .hexpand(true)
        .build();

    let row = GtkBox::new(Orientation::Horizontal, 10);
    row.set_valign(Align::Center);

    let icon = Image::from_icon_name(icon_name);
    icon.set_pixel_size(16);

    let lbl = Label::builder()
        .label(label)
        .xalign(0.0)
        .hexpand(true)
        .build();

    row.append(&icon);
    row.append(&lbl);

    if let Some(sc) = shortcut {
        let sc_lbl = Label::builder()
            .label(sc)
            .css_classes(["menu-shortcut-hint"])
            .build();
        row.append(&sc_lbl);
    }

    btn.set_child(Some(&row));
    btn
}

#[allow(clippy::too_many_arguments)]
fn build_main_window(
    app: &adw::Application,
    client: IpcClient,
    paths: AppPaths,
    initial_theme: CliTheme,
    width: i32,
    height: i32,
    initial_view: &str,
    initial_advanced: bool,
) -> (adw::ApplicationWindow, adw::ToolbarView) {
    let suppress_signals = Rc::new(Cell::new(false));
    let eq_state = Rc::new(RefCell::new(EqConfig::flat_12_band()));
    let latest_status = Rc::new(RefCell::new(None));
    let latest_devices = Rc::new(RefCell::new(Vec::new()));
    let undo = Rc::new(RefCell::new(UndoRedoStack::new(EqConfig::flat_12_band())));
    let curve_state = Rc::new(RefCell::new(CurveState::default()));
    let curve_area = build_curve_canvas(Rc::clone(&curve_state));
    let spectrum_state = Rc::new(RefCell::new(SpectrumViewState::default()));
    let spectrum_area = build_spectrum_canvas(Rc::clone(&spectrum_state));

    // =========================================================================
    // 1. COMPACT STUDIO HEADER BAR
    // =========================================================================
    let view_stack = adw::ViewStack::new();
    let view_switcher = adw::ViewSwitcher::builder()
        .stack(&view_stack)
        .policy(adw::ViewSwitcherPolicy::Wide)
        .build();

    // Top-left brand identity: music icon doubles as immediate EQ On (green) / Off (red) toggle
    let brand_box = GtkBox::new(Orientation::Horizontal, 9);
    brand_box.set_valign(Align::Center);
    let master_power_btn = ToggleButton::builder()
        .active(false)
        .valign(Align::Center)
        .css_classes(["brand-power-btn"])
        .tooltip_text("Engine Offline - click to start tuneseqd and enable equalizer")
        .build();
    let power_music_icon = Image::from_icon_name("multimedia-volume-control-symbolic");
    power_music_icon.set_pixel_size(16);
    power_music_icon.set_halign(Align::Center);
    power_music_icon.set_valign(Align::Center);
    master_power_btn.set_child(Some(&power_music_icon));
    master_power_btn.update_property(&[gtk4::accessible::Property::Label(
        "Turn equalizer on or off",
    )]);
    let brand_title = Label::builder()
        .label(APP_NAME)
        .css_classes(["title-4"])
        .build();
    brand_box.append(&master_power_btn);
    brand_box.append(&brand_title);

    // Target Output pill button (opens Target Speaker Configuration modal)
    let header_output_btn = Button::builder()
        .valign(Align::Center)
        .css_classes(["header-pill"])
        .tooltip_text("Configure target speaker and PipeWire audio engine")
        .build();
    let header_out_inner = GtkBox::new(Orientation::Horizontal, 6);
    header_out_inner.set_valign(Align::Center);
    let header_out_icon = Image::from_icon_name("audio-speakers-symbolic");
    header_out_icon.set_pixel_size(14);
    let header_output_label = Label::builder()
        .label("System Default")
        .max_width_chars(22)
        .ellipsize(gtk4::pango::EllipsizeMode::End)
        .build();
    let header_out_chev = Image::from_icon_name("pan-down-symbolic");
    header_out_chev.set_pixel_size(12);
    header_out_inner.append(&header_out_icon);
    header_out_inner.append(&header_output_label);
    header_out_inner.append(&header_out_chev);
    header_output_btn.set_child(Some(&header_out_inner));
    header_output_btn.update_property(&[gtk4::accessible::Property::Label(
        "Target output device and engine configuration",
    )]);

    // Primary application hamburger popover menu (studio-themed, scannable 3-section hierarchy)
    let menu_popover = Popover::new();
    menu_popover.add_css_class("tuneseq-menu");
    let menu_box = GtkBox::new(Orientation::Vertical, 2);
    menu_box.set_width_request(248);

    let settings_menu_btn = build_menu_item(
        "preferences-system-symbolic",
        "Settings",
        Some("Ctrl+,"),
        false,
    );
    let target_cfg_menu_btn = build_menu_item(
        "audio-speakers-symbolic",
        "Target Speaker & Engine",
        None,
        false,
    );
    let sep_mid = Separator::new(Orientation::Horizontal);
    sep_mid.add_css_class("menu-section-sep");
    let about_btn = build_menu_item("help-about-symbolic", "About tunesEQ", None, false);
    let sep_quit = Separator::new(Orientation::Horizontal);
    sep_quit.add_css_class("menu-section-sep");
    let quit_engine_btn =
        build_menu_item("system-shutdown-symbolic", "Quit Audio Engine", None, true);

    menu_box.append(&settings_menu_btn);
    menu_box.append(&target_cfg_menu_btn);
    menu_box.append(&sep_mid);
    menu_box.append(&about_btn);
    menu_box.append(&sep_quit);
    menu_box.append(&quit_engine_btn);
    menu_popover.set_child(Some(&menu_box));

    let menu_button = gtk4::MenuButton::builder()
        .icon_name("open-menu-symbolic")
        .popover(&menu_popover)
        .valign(Align::Center)
        .css_classes(["header-menu-btn"])
        .tooltip_text("Main menu (Settings, Engine Config, About)")
        .build();
    menu_button.update_property(&[gtk4::accessible::Property::Label("Main menu")]);

    let header = adw::HeaderBar::new();
    header.add_css_class("tuneseq-header");
    header.pack_start(&brand_box);
    header.set_title_widget(Some(&view_switcher));
    header.pack_end(&menu_button);
    header.pack_end(&header_output_btn);

    // =========================================================================
    // 2. CONSOLE VIEW - 2-ROW MODULAR STUDIO GRID
    // =========================================================================
    let console_root = GtkBox::new(Orientation::Vertical, 10);
    console_root.set_margin_top(10);
    console_root.set_margin_bottom(10);
    console_root.set_margin_start(12);
    console_root.set_margin_end(12);
    console_root.set_hexpand(true);
    console_root.set_vexpand(true);

    // --- ROW 1: Multi-Band EQ (~72%) + EQ Presets Quick Sidebar (~28%) ---
    let row1 = GtkBox::new(Orientation::Horizontal, 10);
    row1.set_hexpand(true);
    row1.set_vexpand(true);

    // ROW 1 LEFT: Multi-Band EQ Card
    let eq_card = GtkBox::new(Orientation::Vertical, 8);
    eq_card.add_css_class("console-card");
    eq_card.set_hexpand(true);
    eq_card.set_vexpand(true);

    let eq_card_hdr = GtkBox::new(Orientation::Horizontal, 8);
    eq_card_hdr.set_valign(Align::Center);
    let eq_badge = build_module_badge("multimedia-volume-control-symbolic", "badge-eq");
    let eq_title = Label::builder()
        .label("Multi-Band EQ")
        .css_classes(["module-title"])
        .build();

    let eq_hdr_spacer = GtkBox::new(Orientation::Horizontal, 0);
    eq_hdr_spacer.set_hexpand(true);

    // Segmented Mode Toggle: Graphic 12-Band | Parametric
    let mode_group = GtkBox::new(Orientation::Horizontal, 2);
    mode_group.add_css_class("segmented-group");
    let mode_graphic_btn = ToggleButton::builder()
        .label("Graphic 12-Band")
        .active(!initial_advanced)
        .css_classes(["segmented-btn"])
        .build();
    let mode_param_btn = ToggleButton::builder()
        .label("Parametric")
        .group(&mode_graphic_btn)
        .active(initial_advanced)
        .css_classes(["segmented-btn"])
        .build();
    mode_group.append(&mode_graphic_btn);
    mode_group.append(&mode_param_btn);

    let undo_button = Button::builder()
        .icon_name("edit-undo-symbolic")
        .tooltip_text("Undo (Ctrl+Z)")
        .sensitive(false)
        .css_classes(["icon-tool-btn"])
        .build();
    undo_button.update_property(&[gtk4::accessible::Property::Label("Undo equalizer change")]);

    let redo_button = Button::builder()
        .icon_name("edit-redo-symbolic")
        .tooltip_text("Redo (Ctrl+Shift+Z)")
        .sensitive(false)
        .css_classes(["icon-tool-btn"])
        .build();
    redo_button.update_property(&[gtk4::accessible::Property::Label("Redo equalizer change")]);

    let ab_button = Button::builder()
        .label("A/B (A)")
        .tooltip_text("Switch between A and B equalizer comparison slots")
        .css_classes(["icon-tool-btn", "numeric-readout"])
        .build();

    let reset_button = Button::builder()
        .icon_name("view-refresh-symbolic")
        .tooltip_text("Reset equalizer to Flat (0.0 dB)")
        .css_classes(["icon-tool-btn"])
        .build();
    reset_button.update_property(&[gtk4::accessible::Property::Label("Reset equalizer to flat")]);

    eq_card_hdr.append(&eq_badge);
    eq_card_hdr.append(&eq_title);
    eq_card_hdr.append(&eq_hdr_spacer);
    eq_card_hdr.append(&mode_group);
    eq_card_hdr.append(&undo_button);
    eq_card_hdr.append(&redo_button);
    eq_card_hdr.append(&ab_button);
    eq_card_hdr.append(&reset_button);
    eq_card.append(&eq_card_hdr);

    // 3-Zone EQ Curve subpanel
    let curve_wrap = GtkBox::new(Orientation::Vertical, 0);
    curve_wrap.add_css_class("console-subpanel");
    curve_wrap.append(&curve_area);
    eq_card.append(&curve_wrap);

    // 12-Band Graphic Fader Console (left dB axis + zone-colored ring faders)
    let graphic_console = GtkBox::new(Orientation::Horizontal, 4);
    graphic_console.add_css_class("console-subpanel");
    graphic_console.set_hexpand(true);
    graphic_console.set_vexpand(true);

    let db_axis_col = GtkBox::new(Orientation::Vertical, 0);
    db_axis_col.set_width_request(28);
    db_axis_col.set_vexpand(true);
    db_axis_col.set_margin_top(22);
    db_axis_col.set_margin_bottom(48);
    let mut db_axis_labels = Vec::with_capacity(5);
    for (idx, txt) in ["+12", "+6", "0", "-6", "-12"].iter().enumerate() {
        let lbl = Label::builder()
            .label(*txt)
            .xalign(1.0)
            .vexpand(true)
            .valign(match idx {
                0 => Align::Start,
                4 => Align::End,
                _ => Align::Center,
            })
            .css_classes(["eq-db-axis-label"])
            .build();
        db_axis_col.append(&lbl);
        db_axis_labels.push(lbl);
    }
    graphic_console.append(&db_axis_col);

    let bands_box = GtkBox::new(Orientation::Horizontal, 2);
    bands_box.set_homogeneous(true);
    bands_box.set_hexpand(true);
    bands_box.set_vexpand(true);

    let bands_viewport = Viewport::builder()
        .scroll_to_focus(false)
        .child(&bands_box)
        .build();
    let bands_scroll = ScrolledWindow::builder()
        .hexpand(true)
        .vexpand(true)
        .vscrollbar_policy(gtk4::PolicyType::Never)
        .hscrollbar_policy(gtk4::PolicyType::Automatic)
        .child(&bands_viewport)
        .build();
    graphic_console.append(&bands_scroll);

    let eq_mode_stack = Stack::new();
    eq_mode_stack.set_hexpand(true);
    eq_mode_stack.set_vexpand(true);
    eq_mode_stack.add_named(&graphic_console, Some("graphic"));
    eq_card.append(&eq_mode_stack);

    // ROW 1 RIGHT: EQ Presets Quick-Select Card
    let preset_card = GtkBox::new(Orientation::Vertical, 8);
    preset_card.add_css_class("console-card");
    preset_card.set_width_request(286);
    preset_card.set_hexpand(false);
    preset_card.set_vexpand(true);

    let preset_card_hdr = GtkBox::new(Orientation::Horizontal, 8);
    preset_card_hdr.set_valign(Align::Center);
    let preset_badge = build_module_badge("view-list-symbolic", "badge-presets");
    let preset_title = Label::builder()
        .label("EQ Presets")
        .hexpand(true)
        .xalign(0.0)
        .css_classes(["module-title"])
        .build();

    // Quick save popover button
    let quick_save_pop = Popover::new();
    quick_save_pop.add_css_class("tuneseq-menu");
    let quick_save_box = GtkBox::new(Orientation::Horizontal, 6);
    quick_save_box.set_margin_top(8);
    quick_save_box.set_margin_bottom(8);
    quick_save_box.set_margin_start(8);
    quick_save_box.set_margin_end(8);
    let quick_save_entry = Entry::builder()
        .placeholder_text("Preset name...")
        .width_chars(16)
        .build();
    let quick_save_confirm = Button::builder()
        .label("Save")
        .css_classes(["primary-cta"])
        .build();
    quick_save_box.append(&quick_save_entry);
    quick_save_box.append(&quick_save_confirm);
    quick_save_pop.set_child(Some(&quick_save_box));

    let quick_save_btn = gtk4::MenuButton::builder()
        .icon_name("document-save-symbolic")
        .popover(&quick_save_pop)
        .tooltip_text("Save current EQ as a custom preset")
        .css_classes(["icon-tool-btn"])
        .build();
    quick_save_btn.update_property(&[gtk4::accessible::Property::Label("Save current preset")]);

    let quick_import_btn = Button::builder()
        .icon_name("document-open-symbolic")
        .tooltip_text("Import Equalizer APO, AutoEQ, or JSON preset")
        .css_classes(["icon-tool-btn"])
        .build();
    quick_import_btn.update_property(&[gtk4::accessible::Property::Label("Import preset file")]);

    preset_card_hdr.append(&preset_badge);
    preset_card_hdr.append(&preset_title);
    preset_card_hdr.append(&quick_save_btn);
    preset_card_hdr.append(&quick_import_btn);
    preset_card.append(&preset_card_hdr);

    let quick_preset_search = SearchEntry::builder()
        .placeholder_text("Search 32 presets (KRK, Yamaha, Mackie, Bose...)")
        .hexpand(true)
        .build();
    preset_card.append(&quick_preset_search);

    // Use a plain vertical GtkBox inside a Viewport with scroll_to_focus=false so GTK4 never
    // snaps scroll back up to a previously focused preset card when scrolling with mouse wheel.
    let quick_preset_list = GtkBox::builder()
        .orientation(Orientation::Vertical)
        .spacing(5)
        .css_classes(["preset-sidebar-list"])
        .build();
    let quick_preset_viewport = Viewport::builder()
        .scroll_to_focus(false)
        .child(&quick_preset_list)
        .build();
    let quick_preset_scroll = ScrolledWindow::builder()
        .vexpand(true)
        .hexpand(true)
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .child(&quick_preset_viewport)
        .build();
    preset_card.append(&quick_preset_scroll);

    row1.append(&eq_card);
    row1.append(&preset_card);
    console_root.append(&row1);

    // --- ROW 2: Master Output & Segmented LED Real-Time Spectrum Analyzer ---
    let master_card = GtkBox::new(Orientation::Vertical, 8);
    master_card.add_css_class("console-card");
    master_card.set_hexpand(true);
    master_card.set_vexpand(false);

    let master_hdr = GtkBox::new(Orientation::Horizontal, 8);
    master_hdr.set_valign(Align::Center);
    let master_badge = build_module_badge("audio-volume-high-symbolic", "badge-output");
    let master_title = Label::builder()
        .label("Master Output")
        .css_classes(["module-title"])
        .build();
    let master_spacer = GtkBox::new(Orientation::Horizontal, 0);
    master_spacer.set_hexpand(true);

    // Spectrum Source segmented pill: Output | Input
    let src_group = GtkBox::new(Orientation::Horizontal, 2);
    src_group.add_css_class("segmented-group");
    let src_output_btn = ToggleButton::builder()
        .label("Output")
        .active(true)
        .css_classes(["segmented-btn"])
        .build();
    let src_input_btn = ToggleButton::builder()
        .label("Input")
        .group(&src_output_btn)
        .active(false)
        .css_classes(["segmented-btn"])
        .build();
    src_group.append(&src_output_btn);
    src_group.append(&src_input_btn);

    let spectrum_peaks_btn = ToggleButton::builder()
        .label("Peak Hold")
        .active(true)
        .css_classes(["icon-tool-btn"])
        .tooltip_text("Show peak-hold LED caps on spectrum analyzer")
        .build();

    let target_lbl = Label::builder()
        .label("Target speaker")
        .css_classes(["module-subtitle"])
        .build();
    let master_speaker_dd = DropDown::from_strings(&["System Default"]);
    master_speaker_dd.set_width_request(190);
    master_speaker_dd.set_tooltip_text(Some("Quick target speaker selector"));

    let master_info_btn = Button::builder()
        .icon_name("preferences-system-symbolic")
        .css_classes(["icon-tool-btn"])
        .tooltip_text("Open Target Speaker & Engine Configuration")
        .build();
    master_info_btn.update_property(&[gtk4::accessible::Property::Label(
        "Target speaker and audio engine details",
    )]);

    master_hdr.append(&master_badge);
    master_hdr.append(&master_title);
    master_hdr.append(&master_spacer);
    master_hdr.append(&src_group);
    master_hdr.append(&spectrum_peaks_btn);
    master_hdr.append(&target_lbl);
    master_hdr.append(&master_speaker_dd);
    master_hdr.append(&master_info_btn);
    master_card.append(&master_hdr);

    // Master Output Body: Left (Preamp Dial + Dynamics + Stereo Meters) | Right (LED Spectrum)
    let master_body = GtkBox::new(Orientation::Horizontal, 12);
    master_body.set_hexpand(true);

    let dynamics_panel = GtkBox::new(Orientation::Horizontal, 12);
    dynamics_panel.add_css_class("console-subpanel");
    dynamics_panel.set_hexpand(false);

    // Placeholder callback wired after SharedUi creation via Rc trampoline.
    type DialCallback = Rc<dyn Fn(f64, bool)>;
    let dial_callback_slot: Rc<RefCell<Option<DialCallback>>> = Rc::new(RefCell::new(None));
    let dial_trampoline = {
        let slot = Rc::clone(&dial_callback_slot);
        Rc::new(move |val: f64, commit: bool| {
            let cb_opt = slot.borrow().clone();
            if let Some(cb) = cb_opt {
                cb(val, commit);
            }
        })
    };
    let preamp_dial = PreampDial::new(dial_trampoline);

    let dial_col = GtkBox::new(Orientation::Vertical, 4);
    dial_col.set_valign(Align::Center);
    let preamp_spin_adj = Adjustment::new(0.0, -24.0, 24.0, 0.1, 1.0, 0.0);
    let preamp_spin = SpinButton::builder()
        .adjustment(&preamp_spin_adj)
        .digits(1)
        .width_chars(5)
        .halign(Align::Center)
        .css_classes(["numeric-readout", "compact-spin"])
        .build();
    preamp_spin.update_property(&[gtk4::accessible::Property::Label(
        "Preamp gain numerical input in decibels",
    )]);
    dial_col.append(&preamp_dial.widget);
    dial_col.append(&preamp_spin);

    // Dynamics tiles + stereo L/R meters stack
    let dyn_right_col = GtkBox::new(Orientation::Vertical, 6);
    dyn_right_col.set_width_request(196);
    dyn_right_col.set_valign(Align::Center);

    let tiles_row = GtkBox::new(Orientation::Horizontal, 6);
    tiles_row.set_homogeneous(true);

    let auto_headroom_toggle = ToggleButton::builder()
        .css_classes(["feature-tile"])
        .tooltip_text("Automatically apply combined-response headroom compensation")
        .build();
    let hr_tile_box = GtkBox::new(Orientation::Vertical, 1);
    let hr_tile_title = Label::builder()
        .label("Headroom")
        .css_classes(["feature-tile-title"])
        .build();
    let headroom_sub_label = Label::builder()
        .label("Rec +0.0 dB")
        .css_classes(["feature-tile-sub"])
        .build();
    hr_tile_box.append(&hr_tile_title);
    hr_tile_box.append(&headroom_sub_label);
    auto_headroom_toggle.set_child(Some(&hr_tile_box));

    let limiter_toggle = ToggleButton::builder()
        .css_classes(["feature-tile"])
        .tooltip_text("Optional stereo output peak limiter (-0.3 dBFS ceiling)")
        .build();
    let lim_tile_box = GtkBox::new(Orientation::Vertical, 1);
    let lim_tile_title = Label::builder()
        .label("Limiter")
        .css_classes(["feature-tile-title"])
        .build();
    let lim_tile_sub = Label::builder()
        .label("-0.3 dBFS")
        .css_classes(["feature-tile-sub"])
        .build();
    lim_tile_box.append(&lim_tile_title);
    lim_tile_box.append(&lim_tile_sub);
    limiter_toggle.set_child(Some(&lim_tile_box));

    tiles_row.append(&auto_headroom_toggle);
    tiles_row.append(&limiter_toggle);
    dyn_right_col.append(&tiles_row);

    let meters_state = Rc::new(RefCell::new(StereoMetersState::default()));
    let meters_area = build_meters_canvas(Rc::clone(&meters_state));
    dyn_right_col.append(&meters_area);

    dynamics_panel.append(&dial_col);
    dynamics_panel.append(&dyn_right_col);

    // Right: Segmented LED Real-Time Spectrum Analyzer
    let spectrum_panel = GtkBox::new(Orientation::Vertical, 0);
    spectrum_panel.add_css_class("console-subpanel");
    spectrum_panel.set_hexpand(true);
    spectrum_panel.append(&spectrum_area);

    master_body.append(&dynamics_panel);
    master_body.append(&spectrum_panel);
    master_card.append(&master_body);
    console_root.append(&master_card);

    // =========================================================================
    // 3. FULL PRESETS MANAGER VIEW
    // =========================================================================
    let presets_page = GtkBox::new(Orientation::Vertical, 10);
    presets_page.set_margin_top(12);
    presets_page.set_margin_bottom(12);
    presets_page.set_margin_start(14);
    presets_page.set_margin_end(14);

    let preset_toolbar_card = GtkBox::new(Orientation::Horizontal, 8);
    preset_toolbar_card.add_css_class("console-card");
    let preset_search = SearchEntry::builder()
        .placeholder_text("Search 32 factory (KRK, Yamaha, Mackie, Bose) and custom presets...")
        .hexpand(true)
        .build();
    let save_name_entry = Entry::builder()
        .placeholder_text("New preset name")
        .width_chars(18)
        .build();
    let save_preset_btn = Button::builder()
        .label("Save Current")
        .css_classes(["primary-cta"])
        .build();
    let import_preset_btn = Button::builder()
        .label("Import APO / JSON")
        .css_classes(["header-pill"])
        .build();
    preset_toolbar_card.append(&preset_search);
    preset_toolbar_card.append(&save_name_entry);
    preset_toolbar_card.append(&save_preset_btn);
    preset_toolbar_card.append(&import_preset_btn);

    let preset_list_card = GtkBox::new(Orientation::Vertical, 0);
    preset_list_card.add_css_class("console-card");
    preset_list_card.set_vexpand(true);
    let preset_list_box = ListBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .css_classes(["boxed-list"])
        .build();
    let preset_viewport = Viewport::builder()
        .scroll_to_focus(false)
        .child(&preset_list_box)
        .build();
    let preset_scroll = ScrolledWindow::builder()
        .vexpand(true)
        .hexpand(true)
        .child(&preset_viewport)
        .build();
    preset_list_card.append(&preset_scroll);

    presets_page.append(&preset_toolbar_card);
    presets_page.append(&preset_list_card);

    // =========================================================================
    // 4. FULL DEVICES ROUTING VIEW
    // =========================================================================
    let devices_vbox = GtkBox::new(Orientation::Vertical, 14);
    devices_vbox.set_hexpand(true);
    devices_vbox.set_margin_top(14);
    devices_vbox.set_margin_bottom(14);
    devices_vbox.set_margin_start(18);
    devices_vbox.set_margin_end(18);

    let routing_card = GtkBox::new(Orientation::Vertical, 6);
    routing_card.add_css_class("console-card");
    let routing_group = adw::PreferencesGroup::builder()
        .title("Output Routing")
        .description("tunesEQ uses reversible PipeWire routing and excludes its own virtual sink to prevent feedback loops.")
        .hexpand(true)
        .build();
    let follow_default_row = adw::SwitchRow::builder()
        .title("Follow System Default Output")
        .subtitle(
            "Automatically track default output device changes from GNOME Settings or WirePlumber",
        )
        .active(true)
        .build();
    routing_group.add(&follow_default_row);
    routing_card.append(&routing_group);

    let devices_card = GtkBox::new(Orientation::Vertical, 6);
    devices_card.add_css_class("console-card");
    let devices_group = adw::PreferencesGroup::builder()
        .title("Available Output Devices")
        .description("Select a manual output device or bind a preset to autoload automatically when a device becomes active.")
        .hexpand(true)
        .build();
    devices_card.append(&devices_group);

    devices_vbox.append(&routing_card);
    devices_vbox.append(&devices_card);

    let devices_page = ScrolledWindow::builder()
        .vexpand(true)
        .hexpand(true)
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .child(&devices_vbox)
        .build();

    view_stack.add_titled_with_icon(
        &console_root,
        Some("equalizer"),
        "Console",
        "multimedia-volume-control-symbolic",
    );
    view_stack.add_titled_with_icon(
        &presets_page,
        Some("presets"),
        "Presets",
        "view-list-symbolic",
    );
    view_stack.add_titled_with_icon(
        &devices_page,
        Some("devices"),
        "Devices",
        "audio-speakers-symbolic",
    );
    if matches!(initial_view, "equalizer" | "presets" | "devices") {
        view_stack.set_visible_child_name(initial_view);
    }

    // =========================================================================
    // 5. COMPACT STUDIO FOOTER
    // =========================================================================
    let footer = GtkBox::new(Orientation::Horizontal, 10);
    footer.add_css_class("eq-footer");

    let status_pill = Label::builder()
        .label("Connecting")
        .valign(Align::Center)
        .css_classes(["status-pill", "status-bypassed"])
        .build();
    let sample_rate_label = Label::builder()
        .label("48.0 kHz")
        .css_classes(["caption", "numeric-readout", "module-subtitle"])
        .build();
    let output_device_label = Label::builder()
        .label("Waiting for audio engine...")
        .ellipsize(gtk4::pango::EllipsizeMode::End)
        .hexpand(true)
        .halign(Align::Start)
        .css_classes(["caption", "module-subtitle"])
        .build();
    let clip_badge = Label::builder()
        .label("CLIP")
        .width_chars(11)
        .xalign(0.5)
        .valign(Align::Center)
        .css_classes(["clipping-badge", "clip-hidden"])
        .build();
    let hint_label = Label::builder()
        .label("Double-click fader to reset  |  Ctrl+B On/Off  |  Ctrl+Z Undo  |  Ctrl+, Settings")
        .css_classes(["caption", "module-subtitle"])
        .build();

    footer.append(&status_pill);
    footer.append(&sample_rate_label);
    footer.append(&output_device_label);
    footer.append(&clip_badge);
    footer.append(&hint_label);

    let toast_overlay = adw::ToastOverlay::new();
    toast_overlay.set_child(Some(&view_stack));

    let toolbar_view = adw::ToolbarView::new();
    toolbar_view.add_top_bar(&header);
    toolbar_view.set_content(Some(&toast_overlay));
    toolbar_view.add_bottom_bar(&footer);

    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title(APP_NAME)
        .default_width(width)
        .default_height(height)
        .width_request(920)
        .height_request(620)
        .content(&toolbar_view)
        .build();
    window.add_css_class("tuneseq-window");

    let eq_sender = EqSender::spawn(client.clone());
    let parametric_panel_slot = Rc::new(RefCell::new(None));
    let extended_range_enabled = Rc::new(Cell::new(false));
    let shared = SharedUi {
        client,
        eq_sender,
        paths,
        eq_state,
        latest_status,
        latest_devices,
        last_devices_sig: Rc::new(RefCell::new(None)),
        meters_state,
        meters_area,
        undo,
        curve_state,
        curve_area,
        spectrum_state,
        spectrum_area,
        suppress_signals,
        master_power_btn,
        eq_console_body: eq_mode_stack.clone(),
        header_output_label,
        preamp_dial,
        preamp_spin,
        auto_headroom_toggle,
        headroom_sub_label,
        limiter_toggle,
        bands_box,
        db_axis_labels: Rc::new(db_axis_labels),
        band_controls: Rc::new(RefCell::new(Vec::new())),
        graphic_band_freqs: Rc::new(RefCell::new(Vec::new())),
        extended_range_enabled: Rc::clone(&extended_range_enabled),
        parametric_panel: Rc::clone(&parametric_panel_slot),
        all_presets: Rc::new(RefCell::new(Vec::new())),
        quick_preset_list,
        quick_preset_rows: Rc::new(RefCell::new(Vec::new())),
        quick_preset_search,
        preset_list_box,
        preset_search,
        master_speaker_dd,
        master_speaker_nodes: Rc::new(RefCell::new(vec![None])),
        devices_group,
        device_rows: Rc::new(RefCell::new(Vec::new())),
        follow_default_row,
        status_pill,
        sample_rate_label,
        output_device_label,
        clip_badge,
        clip_hold_ticks: Rc::new(Cell::new(0)),
        ab_button,
        undo_button,
        redo_button,
        reset_button,
        toast_overlay,
    };

    // Build initial 12-band studio faders
    {
        let initial_eq = shared.eq_state.borrow().clone();
        shared.rebuild_graphic_faders_if_needed(&initial_eq);
    }

    // Wire circular PreampDial callback
    {
        let ui_c = shared.clone();
        *dial_callback_slot.borrow_mut() = Some(Rc::new(move |val: f64, push_undo: bool| {
            ui_c.suppress_signals.set(true);
            ui_c.preamp_spin.set_value(val);
            ui_c.suppress_signals.set(false);
            let mut eq = ui_c.eq_state.borrow().clone();
            eq.preamp_db = val;
            ui_c.send_eq_update(eq, push_undo);
        }));
    }

    // Wire Phase 5 ParametricPanel inside Multi-Band EQ card
    let param_on_change = {
        let ui_c = shared.clone();
        Rc::new(move |new_eq: EqConfig| {
            ui_c.send_eq_update(new_eq, true);
        })
    };
    let parametric_panel = ParametricPanel::new(
        Rc::clone(&shared.eq_state),
        DEFAULT_SAMPLE_RATE,
        param_on_change,
    );
    eq_mode_stack.add_named(&parametric_panel.root, Some("parametric"));
    if initial_advanced {
        parametric_panel.sync_from_eq(DEFAULT_SAMPLE_RATE);
        eq_mode_stack.set_visible_child_name("parametric");
    }
    *parametric_panel_slot.borrow_mut() = Some(parametric_panel);

    {
        let stack_c = eq_mode_stack.clone();
        let ui_c = shared.clone();
        mode_param_btn.connect_toggled(move |btn| {
            let sr = ui_c.sample_rate_hz();
            if btn.is_active() {
                let panel_opt = ui_c.parametric_panel.borrow().clone();
                if let Some(panel) = panel_opt {
                    panel.sync_if_dirty(sr);
                }
                stack_c.set_visible_child_name("parametric");
            } else {
                let eq = ui_c.eq_state.borrow().clone();
                let hr = ui_c
                    .latest_status
                    .borrow()
                    .as_ref()
                    .map_or(0.0, |s| s.recommended_headroom_db);
                ui_c.apply_eq_to_widgets(&eq, sr, hr);
                stack_c.set_visible_child_name("graphic");
            }
        });
    }

    // Shared settings state (managed via Settings dialog)
    let current_theme = Rc::new(Cell::new(initial_theme));
    let spec_enabled = Arc::new(AtomicBool::new(true));
    let spec_source_atomic = Arc::new(AtomicU8::new(1)); // 1 = Output, 0 = Input
    let spec_fft_size = Arc::new(AtomicUsize::new(2048));
    let spec_interval_ms = Arc::new(AtomicU64::new(33));
    let grid_lines_enabled = Rc::new(Cell::new(true));
    let background_mode_atomic = Arc::new(AtomicBool::new(true));
    let autostart_enabled_cell = Rc::new(Cell::new(false));

    if let Ok(IpcResponse::Preferences {
        background_mode,
        autostart_enabled,
    }) = shared.client.send(&IpcRequest::GetPreferences)
    {
        background_mode_atomic.store(background_mode, Ordering::Release);
        autostart_enabled_cell.set(autostart_enabled);
    }

    {
        let ss_atom = Arc::clone(&spec_source_atomic);
        let ss = Rc::clone(&shared.spectrum_state);
        let area = shared.spectrum_area.clone();
        src_input_btn.connect_toggled(move |btn| {
            let is_input = btn.is_active();
            ss_atom.store(if is_input { 0 } else { 1 }, Ordering::Release);
            ss.borrow_mut().source = if is_input {
                SpectrumSource::Input
            } else {
                SpectrumSource::Output
            };
            area.queue_draw();
        });
    }
    {
        let ss = Rc::clone(&shared.spectrum_state);
        let area = shared.spectrum_area.clone();
        spectrum_peaks_btn.connect_toggled(move |btn| {
            ss.borrow_mut().show_peak_hold = btn.is_active();
            area.queue_draw();
        });
    }

    let settings_bindings = SettingsBindings {
        current_theme: Rc::clone(&current_theme),
        on_theme_changed: Rc::new(apply_theme),
        spec_enabled: Arc::clone(&spec_enabled),
        on_spectrum_toggled: {
            let se = Arc::clone(&spec_enabled);
            let ss = Rc::clone(&shared.spectrum_state);
            let area = shared.spectrum_area.clone();
            Rc::new(move |on| {
                se.store(on, Ordering::Release);
                let mut st = ss.borrow_mut();
                st.enabled = on;
                if !on {
                    st.clear();
                }
                drop(st);
                area.queue_draw();
            })
        },
        spec_interval_ms: Arc::clone(&spec_interval_ms),
        grid_lines_enabled: Rc::clone(&grid_lines_enabled),
        on_grid_toggled: {
            let cs = Rc::clone(&shared.curve_state);
            let area = shared.curve_area.clone();
            Rc::new(move |on| {
                cs.borrow_mut().show_grid = on;
                area.queue_draw();
            })
        },
        extended_range_enabled: Rc::clone(&extended_range_enabled),
        on_extended_range_toggled: {
            let ui_c = shared.clone();
            Rc::new(move |on| {
                let mut eq = ui_c.eq_state.borrow().clone();
                eq.extended_gain_range = on;
                let sr = ui_c.curve_state.borrow().sample_rate_hz;
                ui_c.apply_eq_to_widgets(&eq, sr, 0.0);
                ui_c.send_eq_update(eq, true);
            })
        },
        background_mode: Arc::clone(&background_mode_atomic),
        autostart_enabled: Rc::clone(&autostart_enabled_cell),
        client: shared.client.clone(),
        on_toast: {
            let ui_c = shared.clone();
            Rc::new(move |msg| ui_c.show_toast(msg))
        },
    };

    let open_settings: Rc<dyn Fn()> = {
        let win = window.clone();
        let bindings = settings_bindings.clone();
        Rc::new(move || {
            present_settings_dialog(&win, bindings.clone());
        })
    };

    let open_about: Rc<dyn Fn()> = {
        let win = window.clone();
        let st = Rc::clone(&shared.latest_status);
        Rc::new(move || {
            present_about_dialog(&win, &st);
        })
    };

    wire_interactions(
        &shared,
        &window,
        &header_output_btn,
        &master_info_btn,
        &settings_menu_btn,
        &target_cfg_menu_btn,
        &about_btn,
        &quit_engine_btn,
        Rc::clone(&open_settings),
        Rc::clone(&open_about),
        &quick_save_pop,
        &quick_save_entry,
        &quick_save_confirm,
        &quick_import_btn,
        &save_name_entry,
        &save_preset_btn,
        &import_preset_btn,
        &menu_popover,
    );

    start_status_polling(
        &shared,
        &window,
        spec_enabled,
        spec_source_atomic,
        spec_fft_size,
        spec_interval_ms,
        background_mode_atomic,
    );

    (window, toolbar_view)
}

#[allow(clippy::too_many_arguments)]
fn wire_interactions(
    ui: &SharedUi,
    window: &adw::ApplicationWindow,
    header_output_btn: &Button,
    master_info_btn: &Button,
    settings_menu_btn: &Button,
    target_cfg_menu_btn: &Button,
    about_btn: &Button,
    quit_engine_btn: &Button,
    open_settings: Rc<dyn Fn()>,
    open_about: Rc<dyn Fn()>,
    quick_save_pop: &Popover,
    quick_save_entry: &Entry,
    quick_save_confirm: &Button,
    quick_import_btn: &Button,
    save_name_entry: &Entry,
    save_preset_btn: &Button,
    import_preset_btn: &Button,
    menu_popover: &Popover,
) {
    // Settings menu button
    {
        let open = Rc::clone(&open_settings);
        let pop = menu_popover.clone();
        settings_menu_btn.connect_clicked(move |_| {
            pop.popdown();
            open();
        });
    }
    // Helper to open the Target Speaker & Engine Configuration modal
    let open_target_modal = {
        let ui_c = ui.clone();
        let win_c = window.clone();
        Rc::new(move || {
            let status = ui_c.latest_status.borrow().clone();
            let devices = ui_c.latest_devices.borrow().clone();
            let ui_toast = ui_c.clone();
            let ui_upd = ui_c.clone();
            present_target_speaker_modal(
                &win_c,
                ui_c.client.clone(),
                ui_c.paths.state_dir.clone(),
                status,
                devices,
                Rc::new(move |msg| ui_toast.show_toast(msg)),
                Rc::new(move |st| ui_upd.apply_engine_status(st, true)),
            );
        })
    };

    {
        let open = Rc::clone(&open_target_modal);
        header_output_btn.connect_clicked(move |_| open());
    }
    {
        let open = Rc::clone(&open_target_modal);
        master_info_btn.connect_clicked(move |_| open());
    }
    {
        let open = Rc::clone(&open_target_modal);
        let pop = menu_popover.clone();
        target_cfg_menu_btn.connect_clicked(move |_| {
            pop.popdown();
            open();
        });
    }

    // Master EQ On/Off music-icon button (HeaderBar)
    {
        let ui_c = ui.clone();
        ui.master_power_btn.connect_toggled(move |btn| {
            if ui_c.suppress_signals.get() {
                return;
            }
            ui_c.set_eq_enabled(btn.is_active());
        });
    }

    // Master Output quick target speaker dropdown
    {
        let ui_c = ui.clone();
        ui.master_speaker_dd.connect_selected_notify(move |dd| {
            if ui_c.suppress_signals.get() {
                return;
            }
            let idx = dd.selected() as usize;
            let target = ui_c
                .master_speaker_nodes
                .borrow()
                .get(idx)
                .cloned()
                .flatten();
            if ui_c
                .client
                .send(&IpcRequest::SelectOutputDevice {
                    node_name: target.clone(),
                })
                .is_ok()
            {
                match target {
                    Some(n) => ui_c.show_toast(&format!("Target speaker: {n}")),
                    None => ui_c.show_toast("Following system default speaker"),
                }
            }
        });
    }

    // Preamp numeric spinbox
    {
        let ui_c = ui.clone();
        ui.preamp_spin.connect_value_changed(move |spin| {
            if ui_c.suppress_signals.get() {
                return;
            }
            let val = (spin.value() * 10.0).round() / 10.0;
            ui_c.preamp_dial.set_value(val);
            let mut eq = ui_c.eq_state.borrow().clone();
            eq.preamp_db = val;
            ui_c.send_eq_update(eq, true);
        });
    }

    // Auto Headroom & Peak Limiter feature tiles
    {
        let ui_c = ui.clone();
        ui.auto_headroom_toggle.connect_toggled(move |btn| {
            if ui_c.suppress_signals.get() {
                return;
            }
            let mut eq = ui_c.eq_state.borrow().clone();
            eq.auto_headroom = btn.is_active();
            ui_c.send_eq_update(eq, true);
        });
    }
    {
        let ui_c = ui.clone();
        ui.limiter_toggle.connect_toggled(move |btn| {
            if ui_c.suppress_signals.get() {
                return;
            }
            let mut eq = ui_c.eq_state.borrow().clone();
            eq.limiter_enabled = btn.is_active();
            ui_c.send_eq_update(eq, true);
        });
    }

    // Preset search filters (quick sidebar + full Presets view)
    {
        let ui_c = ui.clone();
        ui.quick_preset_search.connect_search_changed(move |_| {
            ui_c.rebuild_quick_preset_list();
        });
    }
    {
        let ui_c = ui.clone();
        ui.preset_search.connect_search_changed(move |_| {
            ui_c.rebuild_full_preset_list();
        });
    }

    // Quick save preset from console sidebar
    {
        let ui_c = ui.clone();
        let entry = quick_save_entry.clone();
        let pop = quick_save_pop.clone();
        quick_save_confirm.connect_clicked(move |_| {
            let name = entry.text().trim().to_string();
            if name.is_empty() {
                ui_c.show_toast("Enter a preset name first");
                return;
            }
            match ui_c
                .client
                .send(&IpcRequest::SavePreset { name: name.clone() })
            {
                Ok(IpcResponse::Ack) => {
                    entry.set_text("");
                    pop.popdown();
                    ui_c.show_toast(&format!("Saved preset '{name}'"));
                    if let Ok(IpcResponse::Presets(list)) =
                        ui_c.client.send(&IpcRequest::ListPresets { query: None })
                    {
                        ui_c.refresh_presets_ui(list);
                    }
                }
                Ok(IpcResponse::Error { message, .. }) => ui_c.show_toast(&message),
                _ => ui_c.show_toast("Could not save preset"),
            }
        });
    }

    // Full Presets view Save Current button
    {
        let ui_c = ui.clone();
        let entry = save_name_entry.clone();
        save_preset_btn.connect_clicked(move |_| {
            let name = entry.text().trim().to_string();
            if name.is_empty() {
                ui_c.show_toast("Enter a preset name first");
                return;
            }
            match ui_c
                .client
                .send(&IpcRequest::SavePreset { name: name.clone() })
            {
                Ok(IpcResponse::Ack) => {
                    entry.set_text("");
                    ui_c.show_toast(&format!("Saved preset '{name}'"));
                    if let Ok(IpcResponse::Presets(list)) =
                        ui_c.client.send(&IpcRequest::ListPresets { query: None })
                    {
                        ui_c.refresh_presets_ui(list);
                    }
                }
                Ok(IpcResponse::Error { message, .. }) => ui_c.show_toast(&message),
                _ => ui_c.show_toast("Could not save preset"),
            }
        });
    }

    // Shared Import Preset FileDialog helper
    let open_import_dialog = {
        let ui_c = ui.clone();
        let win_c = window.clone();
        Rc::new(move || {
            let dialog = gtk4::FileDialog::builder()
                .title("Import Equalizer Preset (APO .txt or JSON)")
                .build();
            let ui_inner = ui_c.clone();
            dialog.open(Some(&win_c), gio::Cancellable::NONE, move |res| {
                let Ok(file) = res else {
                    return;
                };
                let Some(path) = file.path() else {
                    return;
                };
                let Ok(content) = std::fs::read_to_string(&path) else {
                    ui_inner.show_toast("Failed to read selected file");
                    return;
                };
                let stem = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("Imported Preset")
                    .to_string();
                let format = if path
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("txt"))
                {
                    "apo"
                } else if content.contains("\"output\"") && content.contains("\"equalizer") {
                    "pipewire_json"
                } else {
                    "native"
                };
                match ui_inner.client.send(&IpcRequest::ImportPreset {
                    name: stem,
                    format: format.to_string(),
                    content,
                }) {
                    Ok(IpcResponse::ImportOk {
                        preset_name,
                        warnings,
                    }) => {
                        let msg = if warnings.is_empty() {
                            format!("Imported '{preset_name}'")
                        } else {
                            format!("Imported '{preset_name}' ({} warning(s))", warnings.len())
                        };
                        ui_inner.show_toast(&msg);
                        if let Ok(IpcResponse::Presets(list)) = ui_inner
                            .client
                            .send(&IpcRequest::ListPresets { query: None })
                        {
                            ui_inner.refresh_presets_ui(list);
                        }
                    }
                    Ok(IpcResponse::Error { message, .. }) => ui_inner.show_toast(&message),
                    _ => ui_inner.show_toast("Import failed"),
                }
            });
        })
    };

    {
        let imp = Rc::clone(&open_import_dialog);
        quick_import_btn.connect_clicked(move |_| imp());
    }
    {
        let imp = Rc::clone(&open_import_dialog);
        import_preset_btn.connect_clicked(move |_| imp());
    }

    // Devices view: Follow System Default toggle
    {
        let ui_c = ui.clone();
        ui.follow_default_row.connect_active_notify(move |row| {
            if ui_c.suppress_signals.get() {
                return;
            }
            if row.is_active()
                && ui_c
                    .client
                    .send(&IpcRequest::SelectOutputDevice { node_name: None })
                    .is_ok()
            {
                ui_c.show_toast("Following system default output device");
            }
        });
    }

    // Undo / Redo / A/B / Reset Flat buttons
    {
        let ui_c = ui.clone();
        ui.undo_button.connect_clicked(move |_| {
            let prev = ui_c.undo.borrow_mut().undo();
            if let Some(eq) = prev {
                let sr = ui_c.sample_rate_hz();
                ui_c.apply_eq_to_widgets(&eq, sr, 0.0);
                ui_c.send_eq_update(eq, false);
            }
        });
    }
    {
        let ui_c = ui.clone();
        ui.redo_button.connect_clicked(move |_| {
            let next = ui_c.undo.borrow_mut().redo();
            if let Some(eq) = next {
                let sr = ui_c.sample_rate_hz();
                ui_c.apply_eq_to_widgets(&eq, sr, 0.0);
                ui_c.send_eq_update(eq, false);
            }
        });
    }
    {
        let ui_c = ui.clone();
        ui.ab_button.connect_clicked(move |_| {
            if let Ok(IpcResponse::Status(st)) = ui_c.client.send(&IpcRequest::ToggleAb) {
                ui_c.apply_engine_status(*st, true);
            }
        });
    }
    {
        let ui_c = ui.clone();
        ui.reset_button.connect_clicked(move |_| {
            let flat = EqConfig::flat_12_band();
            let sr = ui_c.sample_rate_hz();
            ui_c.apply_eq_to_widgets(&flat, sr, 0.0);
            ui_c.send_eq_update(flat, true);
            ui_c.show_toast("Reset equalizer to Flat");
        });
    }

    // Keyboard shortcuts (IME-safe)
    {
        let key_ctrl = gtk4::EventControllerKey::new();
        let ui_c = ui.clone();
        let win = window.clone();
        let open_set = Rc::clone(&open_settings);
        key_ctrl.connect_key_pressed(move |_, key, _, mods| {
            if let Some(focus) = gtk4::prelude::GtkWindowExt::focus(&win) {
                if focus.is::<Entry>()
                    || focus.is::<SearchEntry>()
                    || focus.is::<SpinButton>()
                    || focus.is::<gtk4::Text>()
                {
                    return glib::Propagation::Proceed;
                }
            }
            if mods.contains(gdk::ModifierType::CONTROL_MASK) {
                if key == gdk::Key::b || key == gdk::Key::B {
                    let currently_active = !ui_c.eq_state.borrow().bypass;
                    ui_c.set_eq_enabled(!currently_active);
                    return glib::Propagation::Stop;
                } else if key == gdk::Key::comma {
                    open_set();
                    return glib::Propagation::Stop;
                } else if key == gdk::Key::z {
                    let prev = ui_c.undo.borrow_mut().undo();
                    if let Some(eq) = prev {
                        let sr = ui_c.sample_rate_hz();
                        ui_c.apply_eq_to_widgets(&eq, sr, 0.0);
                        ui_c.send_eq_update(eq, false);
                        return glib::Propagation::Stop;
                    }
                } else if key == gdk::Key::Z
                    || (mods.contains(gdk::ModifierType::SHIFT_MASK) && key == gdk::Key::z)
                {
                    let next = ui_c.undo.borrow_mut().redo();
                    if let Some(eq) = next {
                        let sr = ui_c.sample_rate_hz();
                        ui_c.apply_eq_to_widgets(&eq, sr, 0.0);
                        ui_c.send_eq_update(eq, false);
                        return glib::Propagation::Stop;
                    }
                }
            }
            glib::Propagation::Proceed
        });
        window.add_controller(key_ctrl);
    }

    // About dialog & Quit Engine
    {
        let open = Rc::clone(&open_about);
        let pop = menu_popover.clone();
        about_btn.connect_clicked(move |_| {
            pop.popdown();
            open();
        });
    }
    {
        let ui_c = ui.clone();
        let win = window.clone();
        let pop = menu_popover.clone();
        quit_engine_btn.connect_clicked(move |_| {
            pop.popdown();
            let _ = ui_c.client.send(&IpcRequest::Shutdown);
            win.close();
        });
    }
}

enum PollEvent {
    FullSync {
        status: Box<EngineStatus>,
        devices: Vec<AudioDeviceInfo>,
        presets: Vec<PresetMeta>,
        bindings: Vec<DeviceBindingInfo>,
        spectrum: Option<SpectrumFrame>,
    },
    TickTelemetry(Box<LiveTelemetry>),
    Offline,
}

fn start_status_polling(
    ui: &SharedUi,
    window: &adw::ApplicationWindow,
    spec_enabled: Arc<AtomicBool>,
    spec_source: Arc<AtomicU8>,
    spec_fft_size: Arc<AtomicUsize>,
    spec_interval_ms: Arc<AtomicU64>,
    background_mode: Arc<AtomicBool>,
) {
    let (tx, rx) = mpsc::channel::<PollEvent>();
    let client = ui.client.clone();
    let visible_atomic = Arc::new(AtomicBool::new(true));

    {
        let va = Arc::clone(&visible_atomic);
        window.connect_map(move |_| va.store(true, Ordering::Release));
    }
    {
        let va = Arc::clone(&visible_atomic);
        window.connect_unmap(move |_| va.store(false, Ordering::Release));
    }
    {
        let va = Arc::clone(&visible_atomic);
        window.connect_is_active_notify(move |w| {
            va.store(w.is_visible() && w.is_mapped(), Ordering::Release);
        });
    }
    {
        let va = Arc::clone(&visible_atomic);
        let bg = Arc::clone(&background_mode);
        let c = ui.client.clone();
        window.connect_close_request(move |_| {
            va.store(false, Ordering::Release);
            let _ = c.send(&IpcRequest::SetSpectrumEnabled(false));
            if !bg.load(Ordering::Acquire) {
                let _ = c.send(&IpcRequest::Shutdown);
            }
            glib::Propagation::Proceed
        });
    }

    let vis_bg = Arc::clone(&visible_atomic);
    std::thread::Builder::new()
        .name("tuneseq-poll".to_string())
        .spawn(move || {
            let mut tick = 0u64;
            let mut last_tap_enabled = false;
            let mut silent_ticks = 0u32;
            loop {
                let visible = vis_bg.load(Ordering::Acquire);
                let want_spectrum = visible && spec_enabled.load(Ordering::Acquire);

                if want_spectrum != last_tap_enabled
                    && client
                        .send(&IpcRequest::SetSpectrumEnabled(want_spectrum))
                        .is_ok()
                {
                    last_tap_enabled = want_spectrum;
                }

                if !visible {
                    std::thread::sleep(Duration::from_millis(250));
                    continue;
                }

                let source = if spec_source.load(Ordering::Acquire) == 0 {
                    SpectrumSource::Input
                } else {
                    SpectrumSource::Output
                };
                let fft_size = spec_fft_size.load(Ordering::Acquire);

                let mut audio_active = false;
                if tick % 150 == 0 {
                    match client.send(&IpcRequest::GetStatus) {
                        Ok(IpcResponse::Status(status)) => {
                            audio_active = status.meters.input_peak_left > 1e-5
                                || status.meters.input_peak_right > 1e-5
                                || status.meters.output_peak_left > 1e-5
                                || status.meters.output_peak_right > 1e-5;
                            let spectrum = if want_spectrum {
                                match client.send(&IpcRequest::GetSpectrum { source, fft_size }) {
                                    Ok(IpcResponse::Spectrum(frame)) => Some(frame),
                                    _ => None,
                                }
                            } else {
                                None
                            };
                            let devices = match client.send(&IpcRequest::ListDevices) {
                                Ok(IpcResponse::Devices(d)) => d,
                                _ => Vec::new(),
                            };
                            let presets =
                                match client.send(&IpcRequest::ListPresets { query: None }) {
                                    Ok(IpcResponse::Presets(p)) => p,
                                    _ => Vec::new(),
                                };
                            let bindings = match client.send(&IpcRequest::GetDeviceBindings) {
                                Ok(IpcResponse::DeviceBindings(b)) => b,
                                _ => Vec::new(),
                            };
                            if tx
                                .send(PollEvent::FullSync {
                                    status,
                                    devices,
                                    presets,
                                    bindings,
                                    spectrum,
                                })
                                .is_err()
                            {
                                break;
                            }
                        }
                        _ => {
                            last_tap_enabled = false;
                            if tx.send(PollEvent::Offline).is_err() {
                                break;
                            }
                        }
                    }
                } else {
                    // Single compact IPC packet for both live meters and spectrum (half the syscalls).
                    match client.send(&IpcRequest::GetLiveTelemetry {
                        include_spectrum: want_spectrum,
                        source,
                        fft_size,
                    }) {
                        Ok(IpcResponse::LiveTelemetry(telem)) => {
                            audio_active = telem.meters.input_peak_left > 1e-5
                                || telem.meters.input_peak_right > 1e-5
                                || telem.meters.output_peak_left > 1e-5
                                || telem.meters.output_peak_right > 1e-5;
                            if tx.send(PollEvent::TickTelemetry(telem)).is_err() {
                                break;
                            }
                        }
                        _ => {
                            last_tap_enabled = false;
                            if tx.send(PollEvent::Offline).is_err() {
                                break;
                            }
                        }
                    }
                }

                if audio_active {
                    silent_ticks = 0;
                } else {
                    silent_ticks = silent_ticks.saturating_add(1);
                }

                tick = tick.wrapping_add(1);
                // Adaptive low-CPU polling: back off to 120 ms when audio is silent for >1.5s,
                // snapping back to 33/16 ms the instant audio starts.
                let sleep_ms = if silent_ticks >= 45 {
                    120
                } else if want_spectrum {
                    spec_interval_ms.load(Ordering::Acquire).clamp(16, 100)
                } else {
                    80
                };
                std::thread::sleep(Duration::from_millis(sleep_ms));
            }
        })
        .ok();

    let ui = ui.clone();
    let initialized = Cell::new(false);
    let was_online = Cell::new(true);
    // 60 Hz UI animation ticker: smoothly interpolates peak meters and LED spectrum bars,
    // doing zero drawing work when meters and spectrum are idle.
    glib::timeout_add_local(Duration::from_millis(16), move || {
        let mut latest_evt: Option<PollEvent> = None;
        while let Ok(evt) = rx.try_recv() {
            match evt {
                PollEvent::FullSync {
                    status,
                    devices,
                    presets,
                    bindings,
                    spectrum,
                } => {
                    was_online.set(true);
                    let sync_controls = !initialized.replace(true);
                    let active_dev = status.active_output_device.clone();
                    ui.refresh_presets_ui(presets);
                    ui.refresh_devices_ui(devices, bindings, active_dev.as_deref());
                    ui.apply_engine_status(*status, sync_controls);
                    if let Some(frame) = spectrum {
                        ui.spectrum_state.borrow_mut().ingest_frame(&frame);
                    }
                }
                other => latest_evt = Some(other),
            }
        }
        if let Some(evt) = latest_evt {
            match evt {
                PollEvent::TickTelemetry(telem) => {
                    was_online.set(true);
                    ui.apply_live_telemetry(*telem);
                }
                PollEvent::Offline => {
                    if was_online.replace(false) {
                        ui.apply_offline_status();
                    }
                }
                PollEvent::FullSync { .. } => {}
            }
        }

        // Advance smooth 60 FPS Cairo PPM meters, LED spectrum interpolation, and clip LED hold.
        if ui.meters_state.borrow_mut().tick() {
            ui.meters_area.queue_draw();
        }
        if ui.spectrum_state.borrow_mut().tick_animation() {
            ui.spectrum_area.queue_draw();
        }
        let hold = ui.clip_hold_ticks.get();
        if hold > 0 {
            let next = hold - 1;
            ui.clip_hold_ticks.set(next);
            if next == 0 {
                ui.clip_badge.add_css_class("clip-hidden");
            }
        }

        glib::ControlFlow::Continue
    });
}

fn format_freq_short(freq_hz: f64) -> String {
    if freq_hz >= 1_000.0 {
        let khz = freq_hz / 1_000.0;
        if (khz - khz.round()).abs() < 0.05 {
            format!("{:.0}k", khz.round())
        } else {
            format!("{khz:.1}k")
        }
    } else {
        format!("{:.0}", freq_hz.round())
    }
}

fn format_gain_short(gain_db: f64) -> String {
    if gain_db.abs() < 0.05 {
        "0.0".to_string()
    } else {
        format!("{:+.1}", gain_db)
    }
}

fn freq_zone_classes(freq_hz: f64) -> (&'static str, &'static str) {
    if freq_hz <= 300.0 {
        ("eq-zone-low", "eq-zone-low-text")
    } else if freq_hz <= 2_500.0 {
        ("eq-zone-mid", "eq-zone-mid-text")
    } else {
        ("eq-zone-high", "eq-zone-high-text")
    }
}

/// Captures a live GTK4 window into a PNG file using `WidgetPaintable` (or `snapshot_child`
/// fallback under headless backends) and `gsk::CairoRenderer`.
fn capture_window_png(
    window: &adw::ApplicationWindow,
    content: &adw::ToolbarView,
    req_w: i32,
    req_h: i32,
    out_path: &std::path::Path,
) -> Result<(), String> {
    let w = if window.width() > 1 {
        window.width()
    } else {
        req_w.max(920)
    };
    let h = if window.height() > 1 {
        window.height()
    } else {
        req_h.max(620)
    };

    if content.width() <= 1 || content.height() <= 1 {
        let _ = content.measure(Orientation::Horizontal, -1);
        let _ = content.measure(Orientation::Vertical, w);
        content.allocate(w, h, -1, None);
    }

    let snapshot = gtk4::Snapshot::new();
    let paintable = gtk4::WidgetPaintable::new(Some(window));
    paintable.snapshot(&snapshot, f64::from(w), f64::from(h));
    let node = match snapshot.to_node() {
        Some(n) => n,
        None => {
            let fallback = gtk4::Snapshot::new();
            let bg = if adw::StyleManager::default().is_dark() {
                gdk::RGBA::new(0.047, 0.063, 0.102, 1.0) // #0c101a
            } else {
                gdk::RGBA::new(0.933, 0.949, 0.969, 1.0) // #eef2f7
            };
            fallback.append_color(
                &bg,
                &gtk4::graphene::Rect::new(0.0, 0.0, w as f32, h as f32),
            );
            let mut child_opt = window.first_child();
            while let Some(child) = child_opt {
                if child.is_visible() {
                    if child.width() <= 1 || child.height() <= 1 {
                        let _ = child.measure(Orientation::Horizontal, -1);
                        let _ = child.measure(Orientation::Vertical, w);
                        child.allocate(w, h, -1, None);
                    }
                    window.snapshot_child(&child, &fallback);
                }
                child_opt = child.next_sibling();
            }
            fallback
                .to_node()
                .ok_or_else(|| "snapshot produced empty render node".to_string())?
        }
    };

    let renderer = gtk4::gsk::CairoRenderer::new();
    renderer
        .realize_for_display(&gdk::Display::default().ok_or("no GDK display")?)
        .map_err(|e| format!("CairoRenderer::realize_for_display failed: {e}"))?;
    let rect = gtk4::graphene::Rect::new(0.0, 0.0, w as f32, h as f32);
    let texture = renderer.render_texture(&node, Some(&rect));
    texture
        .save_to_png(out_path)
        .map_err(|e| format!("save_to_png failed: {e}"))?;
    renderer.unrealize();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gui_application_flags_uses_non_unique_in_snap_and_screenshot_mode() {
        assert_eq!(
            gui_application_flags(false, false),
            gio::ApplicationFlags::FLAGS_NONE
        );
        assert_eq!(
            gui_application_flags(false, true),
            gio::ApplicationFlags::NON_UNIQUE
        );
        assert_eq!(
            gui_application_flags(true, false),
            gio::ApplicationFlags::NON_UNIQUE
        );
        assert_eq!(
            gui_application_flags(true, true),
            gio::ApplicationFlags::NON_UNIQUE
        );
    }
}
