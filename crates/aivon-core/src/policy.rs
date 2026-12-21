use std::collections::HashMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::error::ToolError;
use crate::manifest::Capability;

/// Actor-based capability grants. Grants are ceilings: a requested
/// capability passes only when some grant fully covers it.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Policy {
    grants: HashMap<String, Vec<Capability>>,
}

impl Policy {
    pub fn allow(&mut self, actor: &str, cap: Capability) {
        self.grants.entry(actor.to_string()).or_default().push(cap);
    }

    pub fn check(&self, actor: &str, req: &Capability) -> Result<(), ToolError> {
        let ok = self
            .grants
            .get(actor)
            .map(|g| g.iter().any(|granted| covers(granted, req)))
            .unwrap_or(false);
        if ok {
            Ok(())
        } else {
            Err(ToolError::Denied(format!(
                "actor '{actor}' has no grant covering {req:?}"
            )))
        }
    }
}

/// Does `granted` cover `req`? (grant is the ceiling, req the ask)
fn covers(granted: &Capability, req: &Capability) -> bool {
    use Capability::*;
    match (granted, req) {
        (SysInfo, SysInfo) => true,
        (Addon { name: g }, Addon { name: r }) => g == "*" || g == r,
        (Memory { read: g_read, write: g_write }, Memory { read: r_read, write: r_write }) => {
            (!r_read || *g_read) && (!r_write || *g_write)
        }
        (
            Services { read: g_read, write: g_write, approve: g_appr },
            Services { read: r_read, write: r_write, approve: r_appr },
        ) => {
            (!r_read || *g_read) && (!r_write || *g_write) && (!r_appr || *g_appr)
        }
        (
            Fs {
                root: g_root,
                read: g_read,
                write: g_write,
            },
            Fs {
                root: r_root,
                read: r_read,
                write: r_write,
            },
        ) => {
            Path::new(r_root).starts_with(g_root)
                && (!r_read || *g_read)
                && (!r_write || *g_write)
        }
        (
            Exec {
                allow: g_allow,
                timeout_ms: g_timeout,
                max_output_bytes: g_max,
            },
            Exec {
                allow: r_allow,
                timeout_ms: r_timeout,
                max_output_bytes: r_max,
            },
        ) => {
            r_allow.iter().all(|c| g_allow.iter().any(|g| g == c))
                && r_timeout <= g_timeout
                && r_max <= g_max
        }
(
        Capability::Screen { region: g_region, format: g_format },
        Capability::Screen { region: r_region, format: r_format },
    ) => {
        // "full" region is always allowed if format is text/ansi;
        // specific region checks would be enforced by the host adapter.
        g_format == r_format && (r_region == "full" || g_region == r_region)
    }
        (Device { what: g }, Device { what: r }) => g == "*" || g == r,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ceiling_semantics() {
        let mut p = Policy::default();
        p.allow(
            "agent",
            Capability::Fs {
                root: "/jail".into(),
                read: true,
                write: false,
            },
        );
        // read inside jail: ok
        let ok = Capability::Fs {
            root: "/jail/sub".into(),
            read: true,
            write: false,
        };
        assert!(p.check("agent", &ok).is_ok());
        // write: denied (grant ceiling is read-only)
        let w = Capability::Fs {
            root: "/jail".into(),
            read: true,
            write: true,
        };
        assert!(p.check("agent", &w).is_err());
        // outside jail: denied
        let out = Capability::Fs {
            root: "/etc".into(),
            read: true,
            write: false,
        };
        assert!(p.check("agent", &out).is_err());
        // unknown actor: denied
        assert!(p.check("stranger", &out).is_err());
    }

    #[test]
    fn memory_and_services_ceilings() {
        use Capability::{Memory, Services};
        let mut p = Policy::default();
        p.allow("agent", Memory { read: true, write: true });
        p.allow("agent", Services { read: true, write: true, approve: false });
        assert!(p.check("agent", &Memory { read: true, write: false }).is_ok());
        // agent may propose services but never self-approve
        assert!(p
            .check("agent", &Services { read: false, write: false, approve: true })
            .is_err());
        // unknown kind never cross-covers
        assert!(p.check("agent", &Capability::SysInfo).is_err());
    }
}
