use serde::Deserialize;

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum BoundaryAction {
    Allow,
    Warn,
    Deny,
}

impl BoundaryAction {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::Warn => "warn",
            Self::Deny => "deny",
        }
    }
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub struct CrossProjectBoundary {
    pub read: BoundaryAction,
    pub write: BoundaryAction,
}

impl Default for CrossProjectBoundary {
    fn default() -> Self {
        Self {
            read: BoundaryAction::Warn,
            write: BoundaryAction::Deny,
        }
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct RawAgents {
    pub(super) behavior: RawBehavior,
    pub(super) blacklist: Vec<String>,
    harness_order: Vec<String>,
}

impl RawAgents {
    pub(super) fn harness_order(&self) -> anyhow::Result<Vec<crate::session::Harness>> {
        use crate::session::Harness;

        let mut order = Vec::new();
        for name in &self.harness_order {
            let harness = Harness::from_str(name);
            anyhow::ensure!(
                harness != Harness::Unknown,
                "unknown harness {name:?} in agents.harnessOrder"
            );
            anyhow::ensure!(
                !order.contains(&harness),
                "duplicate harness {name:?} in agents.harnessOrder"
            );
            order.push(harness);
        }
        Ok(order)
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct RawBehavior {
    pub(super) cross_project_boundary: CrossProjectBoundary,
}
