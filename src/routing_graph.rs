//! Etcher-owned channel-to-channel routing saved with a Session.
//!
//! Ports name stable device identities. Crosspoints connect individual channels
//! without creating mixer strips for every connection.

use serde::{Deserialize, Serialize};
use std::collections::HashSet;

pub const MAX_PORTS: usize = 64;
pub const MAX_CHANNELS: u16 = 64;
pub const MAX_CROSSPOINTS: usize = MAX_PORTS * MAX_CHANNELS as usize;
pub const MAX_GAIN: f32 = 4.0;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Port {
    /// Stable identity within this graph.
    pub id: String,
    /// Name shown in the routing view.
    pub name: String,
    /// Stable OS endpoint id, or an Etcher-defined ASIO device identity.
    pub device: String,
    /// Number of channels available on this endpoint.
    pub channels: u16,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Crosspoint {
    /// Stable identity within this graph.
    pub id: String,
    /// Port and 1-based channel at the input side.
    pub from: String,
    pub from_channel: u16,
    /// Port and 1-based channel at the output side.
    pub to: String,
    pub to_channel: u16,
    #[serde(default = "one")]
    pub gain: f32,
    #[serde(default)]
    pub muted: bool,
    #[serde(default)]
    pub phase_invert: bool,
}

fn one() -> f32 {
    1.0
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct RoutingGraph {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inputs: Vec<Port>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub outputs: Vec<Port>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub crosspoints: Vec<Crosspoint>,
}

impl RoutingGraph {
    pub fn is_empty(&self) -> bool {
        self.inputs.is_empty() && self.outputs.is_empty() && self.crosspoints.is_empty()
    }

    pub fn check(&self) -> Result<(), String> {
        if self.inputs.len() > MAX_PORTS || self.outputs.len() > MAX_PORTS {
            return Err(format!(
                "routing graph supports at most {MAX_PORTS} input and output ports"
            ));
        }
        if self.crosspoints.len() > MAX_CROSSPOINTS {
            return Err(format!(
                "routing graph supports at most {MAX_CROSSPOINTS} crosspoints"
            ));
        }

        let mut ids = HashSet::new();
        let mut inputs = std::collections::HashMap::new();
        let mut outputs = std::collections::HashMap::new();
        for (ports, map, kind) in [
            (&self.inputs, &mut inputs, "input"),
            (&self.outputs, &mut outputs, "output"),
        ] {
            for port in ports {
                if port.id.trim().is_empty() || port.id.len() > 128 || !ids.insert(port.id.as_str())
                {
                    return Err(format!(
                        "routing {kind} port needs a unique id of 1 to 128 characters"
                    ));
                }
                if port.name.trim().is_empty() || port.name.len() > 256 {
                    return Err(format!(
                        "routing port {} needs a name of 1 to 256 characters",
                        port.id
                    ));
                }
                if port.device.trim().is_empty() || port.device.len() > 512 {
                    return Err(format!(
                        "routing port {} needs a device identity of 1 to 512 characters",
                        port.id
                    ));
                }
                if !(1..=MAX_CHANNELS).contains(&port.channels) {
                    return Err(format!(
                        "routing port {} must have 1 to {MAX_CHANNELS} channels",
                        port.id
                    ));
                }
                map.insert(port.id.as_str(), port.channels);
            }
        }

        let mut edge_ids = HashSet::new();
        let mut points = HashSet::new();
        for edge in &self.crosspoints {
            if edge.id.trim().is_empty()
                || edge.id.len() > 128
                || !edge_ids.insert(edge.id.as_str())
            {
                return Err("every crosspoint needs its own id of 1 to 128 characters".into());
            }
            let from_channels = inputs
                .get(edge.from.as_str())
                .ok_or_else(|| format!("crosspoint {} needs an input port", edge.id))?;
            let to_channels = outputs
                .get(edge.to.as_str())
                .ok_or_else(|| format!("crosspoint {} needs an output port", edge.id))?;
            if !(1..=*from_channels).contains(&edge.from_channel)
                || !(1..=*to_channels).contains(&edge.to_channel)
            {
                return Err(format!(
                    "crosspoint {} uses a channel outside its port",
                    edge.id
                ));
            }
            if !edge.gain.is_finite() || !(0.0..=MAX_GAIN).contains(&edge.gain) {
                return Err(format!(
                    "crosspoint {} gain must be 0 to {MAX_GAIN}",
                    edge.id
                ));
            }
            if !points.insert((
                edge.from.as_str(),
                edge.from_channel,
                edge.to.as_str(),
                edge.to_channel,
            )) {
                return Err(format!(
                    "crosspoint {} duplicates an existing connection",
                    edge.id
                ));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn graph() -> RoutingGraph {
        RoutingGraph {
            inputs: vec![Port {
                id: "mic".into(),
                name: "Microphone".into(),
                device: "asio:quantum-es".into(),
                channels: 2,
            }],
            outputs: vec![Port {
                id: "chat".into(),
                name: "Chat input".into(),
                device: "etcher:feed-1".into(),
                channels: 2,
            }],
            crosspoints: vec![Crosspoint {
                id: "mic-to-chat".into(),
                from: "mic".into(),
                from_channel: 1,
                to: "chat".into(),
                to_channel: 1,
                gain: 1.0,
                muted: false,
                phase_invert: false,
            }],
        }
    }

    #[test]
    fn accepts_a_channel_crosspoint_and_round_trips_it() {
        let g = graph();
        g.check().unwrap();
        assert_eq!(
            serde_json::from_str::<RoutingGraph>(&serde_json::to_string(&g).unwrap()).unwrap(),
            g
        );
    }

    #[test]
    fn rejects_missing_ports_bad_channels_and_duplicate_crosspoints() {
        let mut g = graph();
        g.crosspoints[0].to = "missing".into();
        assert!(g.check().unwrap_err().contains("output port"));
        let mut g = graph();
        g.crosspoints[0].from_channel = 3;
        assert!(g.check().unwrap_err().contains("outside its port"));
        let mut g = graph();
        let mut duplicate = g.crosspoints[0].clone();
        duplicate.id = "other".into();
        g.crosspoints.push(duplicate);
        assert!(g.check().unwrap_err().contains("duplicates"));
    }

    #[test]
    fn rejects_non_finite_and_out_of_range_gain() {
        let mut g = graph();
        g.crosspoints[0].gain = f32::NAN;
        assert!(g.check().unwrap_err().contains("gain"));
        let mut g = graph();
        g.crosspoints[0].gain = MAX_GAIN + 0.1;
        assert!(g.check().unwrap_err().contains("gain"));
    }
}
