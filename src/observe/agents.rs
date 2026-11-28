use crate::model::AgentKind;

use super::process::Proc;

pub struct AgentRow {
    pub kind: AgentKind,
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

pub fn agent_kind(process: &Proc) -> Option<AgentKind> {
    AGENTS
        .iter()
        .find(|row| process.runs_as(row.executable))
        .map(|row| row.kind)
}
