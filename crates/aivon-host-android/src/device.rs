//! Device capability policy: the OS-tier mapping from Android's security
//! model to bus grants. The agent never gets more than the user granted —
//! same ceiling semantics as the desktop capability kernel.

use aivon_core::Capability;

/// Where the supervisor runs: capability surface scales with tier.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tier {
    /// normal app (rarely useful for this — exists to say no)
    App,
    /// no root: foreground + device-owner + accessibility + notifications
    Privileged,
    /// root/custom ROM: full supervisor
    System,
}

#[derive(Debug, Clone)]
pub struct DevicePolicy {
    pub tier: Tier,
    pub mic: bool,
    pub camera: bool,
    pub notifications: bool,
    pub accessibility: bool,
    pub all_files: bool,
}

impl DevicePolicy {
    pub fn minimal() -> DevicePolicy {
        DevicePolicy { tier: Tier::App, mic: false, camera: false, notifications: false, accessibility: false, all_files: false }
    }

    /// Grants the `agent` actor receives for this device state.
    pub fn grants(&self) -> Vec<(&'static str, Capability)> {
        let mut g = Vec::new();
        if self.mic {
            g.push(("media", Capability::Device { what: "media.mic".into() }));
        }
        if self.camera {
            g.push(("media", Capability::Device { what: "media.camera".into() }));
        }
        if self.notifications {
            g.push(("device", Capability::Device { what: "device.notify".into() }));
        }
        if self.accessibility && self.tier != Tier::App {
            g.push(("appctl", Capability::Device { what: "appctl.control".into() }));
        }
        if self.all_files || self.tier == Tier::System {
            g.push(("fs", Capability::Fs { root: "/storage/emulated/0".into(), read: true, write: true }));
        }
        g
    }

    /// Gate check: may this tool call proceed at this tier?
    pub fn allows(&self, tool: &str) -> bool {
        match tool {
            "device" => self.notifications || self.tier == Tier::System,
            "media" => self.mic,
            "appctl" => self.accessibility && self.tier != Tier::App,
            "fs" => self.all_files || self.tier == Tier::System,
            "sys.info" | "memory" | "infer" => true,
            "exec" | "growth" => self.tier == Tier::System, // no binary exec policy on stock Android
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_tier_cannot_exec_even_granted() {
        let p = DevicePolicy { tier: Tier::App, mic: true, notifications: true, accessibility: true, all_files: true, camera: true };
        assert!(!p.allows("exec"));
        assert!(!p.allows("appctl")); // control needs more than an ordinary app
        assert!(p.allows("media"));
    }

    #[test]
    fn system_tier_gets_it_all() {
        let p = DevicePolicy { tier: Tier::System, mic: false, camera: false, notifications: false, accessibility: false, all_files: false };
        assert!(p.allows("exec"));
        assert!(p.allows("fs")); // the supervisor owns the filesystem at system tier
        assert!(p.grants().iter().any(|(_, c)| matches!(c, Capability::Fs { .. })));
    }
}