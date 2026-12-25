use serde::{Deserialize, Serialize};

use crate::constants::{APP_ID, FILTER_NODE_NAME, VIRTUAL_SINK_NAME};

/// Metadata describing an audio output sink discovered from PipeWire.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioDeviceInfo {
    /// PipeWire `node.name` (stable across restarts for the same ALSA/BlueZ endpoint).
    pub node_name: String,
    /// PipeWire runtime node ID (ephemeral; never persisted as device identity).
    pub node_id: u32,
    /// PipeWire object serial (ephemeral within a PipeWire daemon lifetime).
    pub object_serial: u64,
    /// User-friendly description (`node.description`).
    pub description: String,
    /// Optional shorter nickname (`node.nick`).
    pub nick: Option<String>,
    /// Active device route/port name (e.g. `analog-output-headphones`).
    pub route_name: Option<String>,
    /// User-friendly active route description.
    pub route_description: Option<String>,
    /// PipeWire `media.class` (e.g. `Audio/Sink`).
    pub media_class: String,
    /// Session priority (`priority.session`).
    pub priority: i32,
    /// Whether PipeWire's default sink metadata currently points to this sink.
    pub is_default: bool,
}

impl AudioDeviceInfo {
    /// Stable device key suitable for device-specific preset binding.
    /// Does not rely on ephemeral PipeWire node IDs or serials.
    pub fn stable_key(&self) -> String {
        match &self.route_description {
            Some(route) if !route.is_empty() => format!("{}::{}", self.node_name, route),
            _ => self.node_name.clone(),
        }
    }
}

/// Returns true if a PipeWire node belongs to tunesEQ itself and must never be
/// targeted as an output sink (prevents audio routing feedback loops).
pub fn is_own_pipewire_node(
    node_name: Option<&str>,
    app_id: Option<&str>,
    media_role: Option<&str>,
) -> bool {
    if app_id == Some(APP_ID) {
        return true;
    }

    if let Some(name) = node_name {
        if name == VIRTUAL_SINK_NAME || name == FILTER_NODE_NAME || name.starts_with("tunes_eq_") {
            return true;
        }
    }

    let _ = media_role;
    false
}

/// Returns true if `media_class` represents an eligible playback sink.
pub fn is_eligible_output_media_class(media_class: &str) -> bool {
    matches!(
        media_class,
        "Audio/Sink" | "Audio/Sink/Virtual" | "Audio/Duplex"
    )
}

/// Selects the best hardware/external output sink from discovered candidates,
/// excluding tunesEQ's own nodes.
pub fn select_best_output_device<'a>(
    devices: &'a [AudioDeviceInfo],
    preferred_node_name: Option<&str>,
    system_default_node_name: Option<&str>,
) -> Option<&'a AudioDeviceInfo> {
    let eligible: Vec<&AudioDeviceInfo> = devices
        .iter()
        .filter(|d| {
            !is_own_pipewire_node(Some(&d.node_name), None, None)
                && is_eligible_output_media_class(&d.media_class)
        })
        .collect();

    if let Some(pref) = preferred_node_name {
        if let Some(found) = eligible.iter().find(|d| d.node_name == pref) {
            return Some(*found);
        }
    }

    if let Some(sys_default) = system_default_node_name {
        if !is_own_pipewire_node(Some(sys_default), None, None) {
            if let Some(found) = eligible.iter().find(|d| d.node_name == sys_default) {
                return Some(*found);
            }
        }
    }

    eligible
        .into_iter()
        .max_by_key(|d| (d.priority, d.object_serial))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_dev(name: &str, priority: i32, serial: u64) -> AudioDeviceInfo {
        AudioDeviceInfo {
            node_name: name.to_string(),
            node_id: serial as u32,
            object_serial: serial,
            description: name.to_string(),
            nick: None,
            route_name: None,
            route_description: None,
            media_class: "Audio/Sink".to_string(),
            priority,
            is_default: false,
        }
    }

    #[test]
    fn loop_guard_always_excludes_own_nodes() {
        assert!(is_own_pipewire_node(Some(VIRTUAL_SINK_NAME), None, None));
        assert!(is_own_pipewire_node(Some(FILTER_NODE_NAME), None, None));
        assert!(is_own_pipewire_node(Some("anything"), Some(APP_ID), None));
        assert!(!is_own_pipewire_node(
            Some("alsa_output.pci-0000_00_1f.3.analog-stereo"),
            None,
            None
        ));
    }

    #[test]
    fn best_output_device_ignores_own_sink_even_if_default() {
        let devices = vec![
            mk_dev(VIRTUAL_SINK_NAME, 9999, 100),
            mk_dev("alsa_output.internal", 1000, 10),
            mk_dev("bluez_output.AA_BB_CC.1", 1500, 20),
        ];

        let selected = select_best_output_device(&devices, None, Some(VIRTUAL_SINK_NAME));
        assert_eq!(
            selected.map(|d| d.node_name.as_str()),
            Some("bluez_output.AA_BB_CC.1")
        );

        let manual = select_best_output_device(
            &devices,
            Some("alsa_output.internal"),
            Some("bluez_output.AA_BB_CC.1"),
        );
        assert_eq!(
            manual.map(|d| d.node_name.as_str()),
            Some("alsa_output.internal")
        );
    }
}
