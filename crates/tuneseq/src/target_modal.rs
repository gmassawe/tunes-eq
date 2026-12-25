//! Target Speaker & Audio Engine Configuration modal dialog.
//!
//! Styled as a calm, structured two-section hardware dialog:
//! 1. Engine (PipeWire version, sample rate/quantum, recovery status)
//! 2. Output (Target speaker dropdown, active engine state, follow default toggle,
//!    diagnostics export, safe defaults restore, and primary Close action)

use std::path::PathBuf;
use std::rc::Rc;

use gtk4::prelude::*;
use gtk4::{
    Align, Box as GtkBox, Button, DropDown, Image, Label, Orientation, Separator, StringList,
    Switch,
};
use libadwaita as adw;
use libadwaita::prelude::*;
use tunes_common::device::AudioDeviceInfo;
use tunes_common::ipc::{EngineStatus, IpcRequest, IpcResponse};
use tunes_common::state::EngineState;
use tunes_config::atomic::atomic_write;

use crate::ipc_client::IpcClient;

pub fn present_target_speaker_modal(
    parent: &adw::ApplicationWindow,
    client: IpcClient,
    state_dir: PathBuf,
    status: Option<EngineStatus>,
    devices: Vec<AudioDeviceInfo>,
    on_toast: Rc<dyn Fn(&str)>,
    on_status_updated: Rc<dyn Fn(EngineStatus)>,
) {
    let dialog = adw::Dialog::builder()
        .title("Target speaker configuration")
        .content_width(560)
        .follows_content_size(true)
        .build();

    let root = GtkBox::new(Orientation::Vertical, 14);
    root.add_css_class("config-modal-surface");

    // Header
    let header_box = GtkBox::new(Orientation::Vertical, 3);
    let title = Label::builder()
        .label("Target speaker configuration")
        .halign(Align::Start)
        .css_classes(["title-2"])
        .build();
    let subtitle = Label::builder()
        .label("Current PipeWire audio engine status and target output device.")
        .halign(Align::Start)
        .css_classes(["module-subtitle"])
        .build();
    header_box.append(&title);
    header_box.append(&subtitle);
    root.append(&header_box);
    root.append(&Separator::new(Orientation::Horizontal));

    // --- Section 1: Engine / PipeWire ---
    let engine_row = GtkBox::new(Orientation::Horizontal, 16);
    let engine_col = Label::builder()
        .label("Engine")
        .width_request(96)
        .xalign(0.0)
        .valign(Align::Start)
        .css_classes(["config-section-label"])
        .build();
    let engine_details = GtkBox::new(Orientation::Vertical, 10);
    engine_details.set_hexpand(true);

    let engine_healthy = status.as_ref().is_some_and(|s| {
        matches!(
            s.state,
            EngineState::Processing | EngineState::Bypassed | EngineState::Ready
        )
    });

    let pw_text = match &status {
        Some(st) => format!(
            "PipeWire {} ({:.1} kHz, {} frames, reconnects: {})",
            st.pipewire_version.as_deref().unwrap_or("1.0.x"),
            f64::from(st.sample_rate_hz) / 1000.0,
            st.quantum_frames,
            st.reconnect_count,
        ),
        None => "tuneseqd is currently unreachable".to_string(),
    };
    engine_details.append(&build_status_kv_row(engine_healthy, "Status", &pw_text));

    let req_action_text = if engine_healthy {
        "No action required"
    } else {
        "Start or reconnect tuneseqd audio engine"
    };
    let action_row = build_status_kv_row(engine_healthy, "Required action", req_action_text);
    if !engine_healthy {
        let reconnect_btn = Button::builder()
            .label("Reconnect Audio")
            .css_classes(["header-pill"])
            .build();
        let c_rec = client.clone();
        let toast_c = Rc::clone(&on_toast);
        reconnect_btn.connect_clicked(move |_| {
            let _ = c_rec.send(&IpcRequest::TriggerRecovery);
            toast_c("Requested clean PipeWire reconnection");
        });
        action_row.append(&reconnect_btn);
    }
    engine_details.append(&action_row);

    engine_row.append(&engine_col);
    engine_row.append(&engine_details);
    root.append(&engine_row);
    root.append(&Separator::new(Orientation::Horizontal));

    // --- Section 2: Output ---
    let output_row = GtkBox::new(Orientation::Horizontal, 16);
    let output_col = Label::builder()
        .label("Output")
        .width_request(96)
        .xalign(0.0)
        .valign(Align::Start)
        .css_classes(["config-section-label"])
        .build();
    let output_details = GtkBox::new(Orientation::Vertical, 12);
    output_details.set_hexpand(true);

    // Target speaker dropdown row
    let speaker_line = GtkBox::new(Orientation::Horizontal, 12);
    let speaker_lbl = Label::builder()
        .label("Target speaker")
        .width_request(126)
        .xalign(0.0)
        .css_classes(["module-subtitle"])
        .build();

    let mut labels: Vec<String> = vec!["Follow System Default".to_string()];
    let mut node_names: Vec<Option<String>> = vec![None];
    let mut selected_idx = 0u32;

    let active_manual = status
        .as_ref()
        .filter(|s| !s.follow_default_output)
        .and_then(|s| s.active_output_device.as_deref());

    for dev in &devices {
        let suffix = if dev.is_default { " (Default)" } else { "" };
        labels.push(format!("{}{}", dev.description, suffix));
        if active_manual == Some(dev.node_name.as_str()) {
            selected_idx = (node_names.len()) as u32;
        }
        node_names.push(Some(dev.node_name.clone()));
    }

    let str_refs: Vec<&str> = labels.iter().map(String::as_str).collect();
    let model = StringList::new(&str_refs);
    let speaker_dd = DropDown::builder()
        .model(&model)
        .selected(selected_idx)
        .hexpand(true)
        .build();

    let follow_switch = Switch::builder()
        .active(status.as_ref().is_none_or(|s| s.follow_default_output))
        .valign(Align::Center)
        .build();

    {
        let c_sel = client.clone();
        let names = node_names.clone();
        let toast_c = Rc::clone(&on_toast);
        let sw_c = follow_switch.clone();
        speaker_dd.connect_selected_notify(move |dd| {
            let idx = dd.selected() as usize;
            if let Some(target) = names.get(idx) {
                if c_sel
                    .send(&IpcRequest::SelectOutputDevice {
                        node_name: target.clone(),
                    })
                    .is_ok()
                {
                    sw_c.set_active(target.is_none());
                    match target {
                        Some(n) => toast_c(&format!("Switched target speaker to {n}")),
                        None => toast_c("Following system default output device"),
                    }
                }
            }
        });
    }

    speaker_line.append(&speaker_lbl);
    speaker_line.append(&speaker_dd);
    output_details.append(&speaker_line);

    // Engine active state + Follow default target row
    let engine_state_line = GtkBox::new(Orientation::Horizontal, 12);
    let state_label_str = match status.as_ref().map(|s| s.state) {
        Some(EngineState::Processing) => "Active (Processing)",
        Some(EngineState::Bypassed) => "Bypassed (Passthrough)",
        Some(EngineState::Ready) => "Ready",
        Some(EngineState::DeviceUnavailable) => "No output device",
        Some(EngineState::Reconnecting | EngineState::Recovering) => "Reconnecting...",
        _ => "Offline",
    };
    let left_state = build_status_kv_row(engine_healthy, "Audio engine", state_label_str);
    left_state.set_hexpand(true);

    let follow_box = GtkBox::new(Orientation::Horizontal, 8);
    let follow_lbl = Label::builder()
        .label("Use default target")
        .css_classes(["caption", "module-title"])
        .build();
    {
        let c_flw = client.clone();
        let dd_c = speaker_dd.clone();
        let toast_c = Rc::clone(&on_toast);
        follow_switch.connect_state_set(move |_, active| {
            if active {
                dd_c.set_selected(0);
                let _ = c_flw.send(&IpcRequest::SelectOutputDevice { node_name: None });
                toast_c("Following system default output device");
            }
            gtk4::glib::Propagation::Proceed
        });
    }
    follow_box.append(&follow_lbl);
    follow_box.append(&follow_switch);

    engine_state_line.append(&left_state);
    engine_state_line.append(&follow_box);
    output_details.append(&engine_state_line);

    let out_healthy = status
        .as_ref()
        .is_some_and(|s| s.active_output_device.is_some());
    output_details.append(&build_status_kv_row(
        out_healthy,
        "Required action",
        if out_healthy {
            "No action required"
        } else {
            "Connect an audio output device"
        },
    ));

    output_row.append(&output_col);
    output_row.append(&output_details);
    root.append(&output_row);
    root.append(&Separator::new(Orientation::Horizontal));

    // --- Modal Footer Actions ---
    let footer = GtkBox::new(Orientation::Horizontal, 8);

    let export_btn = Button::builder()
        .label("Export Diagnostics")
        .css_classes(["header-pill"])
        .tooltip_text("Write sanitized diagnostic report (no audio content or secrets)")
        .build();
    {
        let c_exp = client.clone();
        let dir_c = state_dir.clone();
        let toast_c = Rc::clone(&on_toast);
        export_btn.connect_clicked(move |_| match c_exp.send(&IpcRequest::GetDiagnostics) {
            Ok(IpcResponse::Diagnostics(rep)) => {
                let out_path = dir_c.join("diagnostics-report.json");
                match serde_json::to_vec_pretty(&rep)
                    .map_err(|e| e.to_string())
                    .and_then(|bytes| atomic_write(&out_path, &bytes).map_err(|e| e.to_string()))
                {
                    Ok(()) => toast_c(&format!("Diagnostics saved to {}", out_path.display())),
                    Err(e) => toast_c(&format!("Diagnostics export failed: {e}")),
                }
            }
            _ => toast_c("Audio engine unreachable for diagnostics"),
        });
    }

    let recover_btn = Button::builder()
        .label("Reconnect")
        .css_classes(["header-pill"])
        .tooltip_text("Trigger a clean PipeWire session reconnection")
        .build();
    {
        let c_rec = client.clone();
        let toast_c = Rc::clone(&on_toast);
        recover_btn.connect_clicked(move |_| {
            let _ = c_rec.send(&IpcRequest::TriggerRecovery);
            toast_c("Requested PipeWire reconnection");
        });
    }

    let restore_btn = Button::builder()
        .label("Restore Defaults")
        .css_classes(["flat"])
        .tooltip_text("Restore safe default configuration and Flat EQ")
        .build();
    {
        let c_rst = client.clone();
        let toast_c = Rc::clone(&on_toast);
        let upd_c = Rc::clone(&on_status_updated);
        restore_btn.connect_clicked(move |_| {
            if let Ok(IpcResponse::Status(st)) = c_rst.send(&IpcRequest::RestoreDefaults) {
                upd_c(*st);
                toast_c("Restored safe defaults and Flat EQ");
            }
        });
    }

    let spacer = GtkBox::new(Orientation::Horizontal, 0);
    spacer.set_hexpand(true);

    let close_btn = Button::builder()
        .label("Close")
        .css_classes(["primary-cta"])
        .build();
    {
        let dlg = dialog.clone();
        close_btn.connect_clicked(move |_| {
            dlg.close();
        });
    }

    footer.append(&export_btn);
    footer.append(&recover_btn);
    footer.append(&restore_btn);
    footer.append(&spacer);
    footer.append(&close_btn);
    root.append(&footer);

    dialog.set_child(Some(&root));
    dialog.present(Some(parent));
}

fn build_status_kv_row(ok: bool, key: &str, value: &str) -> GtkBox {
    let row = GtkBox::new(Orientation::Horizontal, 8);
    let icon = Image::from_icon_name(if ok {
        "emblem-ok-symbolic"
    } else {
        "dialog-warning-symbolic"
    });
    icon.add_css_class(if ok {
        "status-ok-icon"
    } else {
        "status-warn-icon"
    });
    let key_lbl = Label::builder()
        .label(key)
        .width_request(104)
        .xalign(0.0)
        .css_classes(["caption", "module-title"])
        .build();
    let val_lbl = Label::builder()
        .label(value)
        .xalign(0.0)
        .ellipsize(gtk4::pango::EllipsizeMode::End)
        .hexpand(true)
        .css_classes(["module-subtitle", "numeric-readout"])
        .build();

    row.append(&icon);
    row.append(&key_lbl);
    row.append(&val_lbl);
    row
}
