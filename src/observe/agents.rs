//! The agent kinds hogtop knows. A new agent is one row.

use crate::model::AgentKind;

use super::process::Proc;

pub struct AgentRow {
    pub kind: AgentKind,
    /// The name its process runs as, see [`Proc::executables`].
    pub executable: &'static str,
}

pub const AGENTS: &[AgentRow] = &[
    AgentRow {
        kind: AgentKind::Claude,
        executable: "claude",
    },
    AgentRow {
        kind: AgentKind::Codex,
        executable: "codex",
    },
    AgentRow {
        kind: AgentKind::Opencode,
        executable: "opencode",
    },
    AgentRow {
        kind: AgentKind::Gemini,
        executable: "gemini",
    },
    AgentRow {
        kind: AgentKind::CursorAgent,
        executable: "cursor-agent",
    },
];

/// The agent kind this process is, if it is an agent.
pub fn agent_kind(process: &Proc) -> Option<AgentKind> {
    AGENTS
        .iter()
        .find(|row| process.executables().any(|name| name == row.executable))
        .map(|row| row.kind)
}
