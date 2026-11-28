use std::path::PathBuf;

use hogtop::model::{
    AgentKind, AgentSession, BudgetPoints, Class, Owner, Pid, Pool, Ticket, UnixMillis, WaitState,
    Waiter, Worktree,
};

fn owner(agent: Option<AgentKind>) -> Owner {
    Owner {
        agent: agent.map(|kind| AgentSession {
            pid: Pid(42),
            started_at: UnixMillis(1_000),
            kind,
        }),
        worktree: Some(Worktree {
            root: PathBuf::from("/repo"),
        }),
    }
}

#[test]
fn a_command_without_an_agent_ancestor_is_a_persons_and_goes_first() {
    assert_eq!(owner(None).class(), Class::Person);
    assert_eq!(owner(Some(AgentKind::Codex)).class(), Class::Agent);
    assert!(Class::Person < Class::Agent);
}

#[test]
fn a_kept_waiter_survives_its_record_file() {
    let waiter = Waiter {
        ticket: Ticket(7),
        pool: Pool("default".into()),
        points: BudgetPoints(2),
        budget: BudgetPoints(4),
        owner: owner(Some(AgentKind::CursorAgent)),
        cwd: PathBuf::from("/repo/packages/app"),
        command: vec!["pnpm".into(), "test".into()],
        since: UnixMillis(2_000),
        state: WaitState::Kept {
            until: UnixMillis(602_000),
        },
    };
    let json = serde_json::to_string(&waiter).unwrap();
    assert!(json.contains("\"cursor-agent\""), "{json}");
    assert_eq!(serde_json::from_str::<Waiter>(&json).unwrap(), waiter);
}
