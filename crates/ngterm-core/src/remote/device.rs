//! The device a viewer names in its hello (upstream's `PresentationDevice.swift`), and the devices that lead a session's
//! panes. A device is for display only: it proves nothing about the key that connected.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::frames::parse_uuid;
use crate::pane_env::uuid_string;

/// A device this build knows by name. A desktop names none.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PresentationDevice {
    Iphone,
    /// This build's addition.
    Android,
}

impl PresentationDevice {
    /// The device with the wire name `raw`, `None` for one this build does not know.
    #[must_use]
    pub fn from_wire(raw: &str) -> Option<Self> {
        match raw {
            "iphone" => Some(Self::Iphone),
            "android" => Some(Self::Android),
            _ => None,
        }
    }

    #[must_use]
    pub const fn wire_name(self) -> &'static str {
        match self {
            Self::Iphone => "iphone",
            Self::Android => "android",
        }
    }

    /// The title of the cover over a pane that this device leads.
    #[must_use]
    pub const fn cover_title(self) -> &'static str {
        match self {
            Self::Iphone => "In use from iPhone",
            Self::Android => "In use from Android",
        }
    }
}

/// The device of the viewer that leads each of a session's panes, by pane id (upstream's `PresentationLeadDevices`). A
/// pane led from a desktop is left out. Each one replaces the last.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PresentationLeadDevices {
    pub panes: BTreeMap<String, String>,
}

impl PresentationLeadDevices {
    #[must_use]
    pub fn new(devices: &BTreeMap<Uuid, PresentationDevice>) -> Self {
        Self {
            panes: devices
                .iter()
                .map(|(pane, device)| (uuid_string(*pane), device.wire_name().to_owned()))
                .collect(),
        }
    }

    /// The devices this build knows.
    #[must_use]
    pub fn devices(&self) -> BTreeMap<Uuid, PresentationDevice> {
        self.panes
            .iter()
            .filter_map(|(pane, device)| Some((parse_uuid(pane)?, PresentationDevice::from_wire(device)?)))
            .collect()
    }
}
