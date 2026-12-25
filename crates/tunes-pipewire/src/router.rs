//! Pure PipeWire graph state and reversible routing planner.
//!
//! Kept free of PipeWire C handles so routing invariants, loop guards,
//! channel matching, and cleanup behavior are deterministically unit-tested.

use std::collections::{BTreeMap, HashSet};

use tunes_common::device::{
    is_eligible_output_media_class, is_own_pipewire_node, select_best_output_device,
    AudioDeviceInfo,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PortDirection {
    Input,
    Output,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortRecord {
    pub id: u32,
    pub node_id: u32,
    pub direction: PortDirection,
    pub channel: String,
    pub port_name: String,
    pub is_monitor: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeRecord {
    pub id: u32,
    pub serial: u64,
    pub name: String,
    pub description: String,
    pub nick: Option<String>,
    pub media_class: String,
    pub app_id: Option<String>,
    pub priority: i32,
    pub route_name: Option<String>,
    pub route_description: Option<String>,
}

impl NodeRecord {
    pub fn to_device_info(&self, default_sink_name: Option<&str>) -> AudioDeviceInfo {
        AudioDeviceInfo {
            node_name: self.name.clone(),
            node_id: self.id,
            object_serial: self.serial,
            description: if self.description.is_empty() {
                self.name.clone()
            } else {
                self.description.clone()
            },
            nick: self.nick.clone(),
            route_name: self.route_name.clone(),
            route_description: self.route_description.clone(),
            media_class: self.media_class.clone(),
            priority: self.priority,
            is_default: default_sink_name == Some(self.name.as_str()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DesiredPortLink {
    pub output_node_id: u32,
    pub output_port_id: u32,
    pub input_node_id: u32,
    pub input_port_id: u32,
}

#[derive(Debug, Default)]
pub struct GraphRouter {
    pub nodes: BTreeMap<u32, NodeRecord>,
    pub ports: BTreeMap<u32, PortRecord>,
    pub default_sink_name: Option<String>,
    pub manual_output_device: Option<String>,
    pub routed_stream_ids: HashSet<u32>,
}

impl GraphRouter {
    pub fn upsert_node(&mut self, node: NodeRecord) {
        self.nodes.insert(node.id, node);
    }

    pub fn remove_global(&mut self, id: u32) {
        self.nodes.remove(&id);
        self.ports.remove(&id);
        self.routed_stream_ids.remove(&id);
    }

    pub fn upsert_port(&mut self, port: PortRecord) {
        self.ports.insert(port.id, port);
    }

    pub fn set_default_sink(&mut self, name: Option<String>) {
        self.default_sink_name = name;
    }

    pub fn set_manual_output_device(&mut self, node_name: Option<String>) {
        self.manual_output_device = node_name;
    }

    pub fn find_node_by_name(&self, name: &str) -> Option<&NodeRecord> {
        self.nodes.values().find(|n| n.name == name)
    }

    /// Lists eligible output devices, strictly excluding tunesEQ's own nodes.
    pub fn eligible_output_devices(&self) -> Vec<AudioDeviceInfo> {
        let default_name = self.default_sink_name.as_deref();
        let mut list: Vec<AudioDeviceInfo> = self
            .nodes
            .values()
            .filter(|n| {
                !is_own_pipewire_node(Some(&n.name), n.app_id.as_deref(), None)
                    && is_eligible_output_media_class(&n.media_class)
            })
            .map(|n| n.to_device_info(default_name))
            .collect();
        list.sort_by(|a, b| {
            b.is_default
                .cmp(&a.is_default)
                .then_with(|| b.priority.cmp(&a.priority))
                .then_with(|| a.description.cmp(&b.description))
        });
        list
    }

    /// Resolves the active hardware/external output sink, preventing self-routing loops.
    pub fn resolve_target_output(&self) -> Option<AudioDeviceInfo> {
        let eligible = self.eligible_output_devices();
        select_best_output_device(
            &eligible,
            self.manual_output_device.as_deref(),
            self.default_sink_name.as_deref(),
        )
        .cloned()
    }

    /// Returns stereo port links connecting `virtual_sink -> filter -> target_sink`.
    /// Orders downstream (`filter -> target_sink`) before upstream (`virtual_sink -> filter`)
    /// to avoid transient null output buffers on link creation.
    pub fn plan_pipeline_links(
        &self,
        virtual_sink_id: u32,
        filter_node_id: u32,
        target_sink_id: u32,
    ) -> Vec<DesiredPortLink> {
        if target_sink_id == virtual_sink_id || target_sink_id == filter_node_id {
            return Vec::new();
        }

        let Some((vs_out_l, vs_out_r)) =
            self.find_stereo_ports(virtual_sink_id, PortDirection::Output, true)
        else {
            return Vec::new();
        };
        let Some((flt_in_l, flt_in_r)) =
            self.find_stereo_ports(filter_node_id, PortDirection::Input, false)
        else {
            return Vec::new();
        };
        let Some((flt_out_l, flt_out_r)) =
            self.find_stereo_ports(filter_node_id, PortDirection::Output, false)
        else {
            return Vec::new();
        };
        let Some((dst_in_l, dst_in_r)) =
            self.find_stereo_ports(target_sink_id, PortDirection::Input, false)
        else {
            return Vec::new();
        };

        vec![
            // Downstream first: filter -> output device
            DesiredPortLink {
                output_node_id: filter_node_id,
                output_port_id: flt_out_l,
                input_node_id: target_sink_id,
                input_port_id: dst_in_l,
            },
            DesiredPortLink {
                output_node_id: filter_node_id,
                output_port_id: flt_out_r,
                input_node_id: target_sink_id,
                input_port_id: dst_in_r,
            },
            // Upstream second: virtual sink monitor -> filter
            DesiredPortLink {
                output_node_id: virtual_sink_id,
                output_port_id: vs_out_l,
                input_node_id: filter_node_id,
                input_port_id: flt_in_l,
            },
            DesiredPortLink {
                output_node_id: virtual_sink_id,
                output_port_id: vs_out_r,
                input_node_id: filter_node_id,
                input_port_id: flt_in_r,
            },
        ]
    }

    /// Returns playback stream node IDs (`Stream/Output/Audio`) that should be routed
    /// through `tunes_eq_sink` and have not yet been routed.
    pub fn unrouted_playback_streams(&self) -> Vec<u32> {
        self.nodes
            .values()
            .filter(|n| {
                n.media_class == "Stream/Output/Audio"
                    && !is_own_pipewire_node(Some(&n.name), n.app_id.as_deref(), None)
                    && !self.routed_stream_ids.contains(&n.id)
            })
            .map(|n| n.id)
            .collect()
    }

    fn find_stereo_ports(
        &self,
        node_id: u32,
        direction: PortDirection,
        prefer_monitor: bool,
    ) -> Option<(u32, u32)> {
        let mut candidates: Vec<&PortRecord> = self
            .ports
            .values()
            .filter(|p| p.node_id == node_id && p.direction == direction)
            .collect();

        if prefer_monitor {
            let monitors: Vec<&PortRecord> = candidates
                .iter()
                .copied()
                .filter(|p| p.is_monitor)
                .collect();
            if monitors.len() >= 2 {
                candidates = monitors;
            }
        }

        let left = candidates
            .iter()
            .find(|p| p.channel == "FL" || p.port_name.ends_with("_FL"))
            .or_else(|| candidates.iter().find(|p| p.channel == "AUX0"))
            .or_else(|| candidates.iter().find(|p| p.channel == "MONO"))
            .or_else(|| candidates.first())?;

        let right = candidates
            .iter()
            .find(|p| p.channel == "FR" || p.port_name.ends_with("_FR"))
            .or_else(|| candidates.iter().find(|p| p.channel == "AUX1"))
            .or_else(|| candidates.iter().find(|p| p.id != left.id))
            .or_else(|| {
                if left.channel == "MONO" {
                    Some(left)
                } else {
                    None
                }
            })?;

        Some((left.id, right.id))
    }
}

#[cfg(test)]
mod tests {
    use tunes_common::constants::{APP_ID, FILTER_NODE_NAME, VIRTUAL_SINK_NAME};

    use super::*;

    fn mk_node(
        id: u32,
        name: &str,
        media_class: &str,
        app_id: Option<&str>,
        priority: i32,
    ) -> NodeRecord {
        NodeRecord {
            id,
            serial: u64::from(id) + 100,
            name: name.to_string(),
            description: name.to_string(),
            nick: None,
            media_class: media_class.to_string(),
            app_id: app_id.map(str::to_string),
            priority,
            route_name: None,
            route_description: None,
        }
    }

    fn add_stereo_ports(
        router: &mut GraphRouter,
        node_id: u32,
        base_port_id: u32,
        dir: PortDirection,
        is_monitor: bool,
    ) {
        router.upsert_port(PortRecord {
            id: base_port_id,
            node_id,
            direction: dir,
            channel: "FL".to_string(),
            port_name: "port_FL".to_string(),
            is_monitor,
        });
        router.upsert_port(PortRecord {
            id: base_port_id + 1,
            node_id,
            direction: dir,
            channel: "FR".to_string(),
            port_name: "port_FR".to_string(),
            is_monitor,
        });
    }

    #[test]
    fn plans_downstream_first_links_and_excludes_own_nodes() {
        let mut router = GraphRouter::default();
        router.upsert_node(mk_node(
            10,
            VIRTUAL_SINK_NAME,
            "Audio/Sink",
            Some(APP_ID),
            0,
        ));
        router.upsert_node(mk_node(
            20,
            FILTER_NODE_NAME,
            "Audio/Filter",
            Some(APP_ID),
            0,
        ));
        router.upsert_node(mk_node(
            30,
            "alsa_output.speakers",
            "Audio/Sink",
            None,
            1000,
        ));
        router.upsert_node(mk_node(40, "Firefox", "Stream/Output/Audio", None, 0));

        add_stereo_ports(&mut router, 10, 100, PortDirection::Output, true);
        add_stereo_ports(&mut router, 20, 200, PortDirection::Input, false);
        add_stereo_ports(&mut router, 20, 210, PortDirection::Output, false);
        add_stereo_ports(&mut router, 30, 300, PortDirection::Input, false);

        router.set_default_sink(Some(VIRTUAL_SINK_NAME.to_string()));
        let target = router.resolve_target_output().unwrap();
        assert_eq!(target.node_id, 30);

        let links = router.plan_pipeline_links(10, 20, target.node_id);
        assert_eq!(links.len(), 4);
        assert_eq!(links[0].output_node_id, 20);
        assert_eq!(links[0].input_node_id, 30);
        assert_eq!(links[2].output_node_id, 10);
        assert_eq!(links[2].input_node_id, 20);

        // Self-loop must yield empty plan.
        assert!(router.plan_pipeline_links(10, 20, 10).is_empty());

        // Playback stream discovered for routing.
        assert_eq!(router.unrouted_playback_streams(), vec![40]);
    }

    #[test]
    fn waits_for_both_stereo_ports_before_linking() {
        let mut router = GraphRouter::default();
        add_stereo_ports(&mut router, 10, 100, PortDirection::Output, true);
        add_stereo_ports(&mut router, 20, 200, PortDirection::Input, false);
        // Only FL output registered on filter so far (FR has not arrived yet).
        router.upsert_port(PortRecord {
            id: 210,
            node_id: 20,
            direction: PortDirection::Output,
            channel: "FL".to_string(),
            port_name: "output_FL".to_string(),
            is_monitor: false,
        });
        add_stereo_ports(&mut router, 30, 300, PortDirection::Input, false);

        assert!(router.plan_pipeline_links(10, 20, 30).is_empty());

        // Once FR arrives, all 4 distinct stereo links are planned.
        router.upsert_port(PortRecord {
            id: 211,
            node_id: 20,
            direction: PortDirection::Output,
            channel: "FR".to_string(),
            port_name: "output_FR".to_string(),
            is_monitor: false,
        });
        let links = router.plan_pipeline_links(10, 20, 30);
        assert_eq!(links.len(), 4);
        assert_ne!(links[0].output_port_id, links[1].output_port_id);
    }
}
