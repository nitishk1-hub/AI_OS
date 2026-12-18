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
        assert!(p.check("stranger", &ok).is_err());
    }
}
