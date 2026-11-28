//! The admission function: which records leave the state, and which waiters
//! take their points. It reads no file and no clock, so a table of cases
//! covers it.

use std::collections::HashSet;

use crate::model::{BudgetPoints, Ticket, UnixMillis, WaitState};

use super::State;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    /// The record's process is gone, or its kept place ran out.
    Drop(Ticket),
    /// The waiter takes its points and becomes a holder.
    Admit(Ticket),
}

/// `live` holds the tickets whose process still keeps its lock. A kept waiter
/// has no process: it keeps its place until `until` but blocks no one, since
/// nobody is there to run.
pub fn admit(
    state: &State,
    live: &HashSet<Ticket>,
    now: UnixMillis,
    budget: BudgetPoints,
) -> Vec<Decision> {
    let mut decisions = Vec::new();
    let mut used = 0;
    for holder in &state.holders {
        if live.contains(&holder.ticket) {
            used += holder.points.0;
        } else {
            decisions.push(Decision::Drop(holder.ticket));
        }
    }

    let mut line = Vec::new();
    for waiter in &state.waiters {
        match waiter.state {
            WaitState::Waiting if live.contains(&waiter.ticket) => line.push(waiter),
            WaitState::Waiting => decisions.push(Decision::Drop(waiter.ticket)),
            WaitState::Kept { until } if until <= now => {
                decisions.push(Decision::Drop(waiter.ticket));
            }
            WaitState::Kept { .. } => {}
        }
    }
    line.sort_by_key(|waiter| (waiter.owner.class(), waiter.ticket));

    for waiter in line {
        if used + waiter.points.0 > budget.0 {
            break;
        }
        used += waiter.points.0;
        decisions.push(Decision::Admit(waiter.ticket));
    }
    decisions
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::model::{
        AgentKind, AgentSession, Class, Holder, Label, Liveness, Owner, Pid, Pool, Waiter,
    };

    use Decision::{Admit, Drop};

    const NOW: UnixMillis = UnixMillis(1_000);

    fn owner(class: Class) -> Owner {
        Owner {
            agent: (class == Class::Agent).then_some(AgentSession {
                pid: Pid(7),
                started_at: UnixMillis(0),
                kind: AgentKind::Claude,
            }),
            worktree: None,
        }
    }

    fn holder(ticket: u64, points: u32) -> Holder {
        Holder {
            ticket: Ticket(ticket),
            pool: Pool("default".into()),
            points: BudgetPoints(points),
            owner: owner(Class::Agent),
            label: Label::Command("cargo".into()),
            since: UnixMillis(0),
            liveness: Liveness::Lock,
        }
    }

    fn waiter(ticket: u64, class: Class, since: u64, points: u32) -> Waiter {
        Waiter {
            ticket: Ticket(ticket),
            pool: Pool("default".into()),
            points: BudgetPoints(points),
            owner: owner(class),
            cwd: PathBuf::from("/repo"),
            command: vec!["cargo".into(), "test".into()],
            since: UnixMillis(since),
            state: WaitState::Waiting,
        }
    }

    fn kept(ticket: u64, since: u64, until: u64) -> Waiter {
        Waiter {
            state: WaitState::Kept {
                until: UnixMillis(until),
            },
            ..waiter(ticket, Class::Person, since, 1)
        }
    }

    struct Case {
        name: &'static str,
        budget: u32,
        holders: Vec<Holder>,
        waiters: Vec<Waiter>,
        /// Every other ticket is live.
        dead: &'static [u64],
        expected: Vec<Decision>,
    }

    #[test]
    fn admission_table() {
        use Class::{Agent, Person};
        let cases = [
            Case {
                name: "a free queue admits the head",
                budget: 2,
                holders: vec![],
                waiters: vec![waiter(1, Agent, 10, 1)],
                dead: &[],
                expected: vec![Admit(Ticket(1))],
            },
            Case {
                name: "a full budget admits no one",
                budget: 2,
                holders: vec![holder(1, 1), holder(2, 1)],
                waiters: vec![waiter(3, Person, 10, 1)],
                dead: &[],
                expected: vec![],
            },
            Case {
                name: "a person goes before an agent that arrived earlier",
                budget: 1,
                holders: vec![],
                waiters: vec![waiter(1, Agent, 10, 1), waiter(2, Person, 20, 1)],
                dead: &[],
                expected: vec![Admit(Ticket(2))],
            },
            Case {
                name: "agents keep first-come order by ticket, even after the clock stepped back",
                budget: 1,
                holders: vec![],
                waiters: vec![waiter(1, Agent, 20, 1), waiter(2, Agent, 10, 1)],
                dead: &[],
                expected: vec![Admit(Ticket(1))],
            },
            Case {
                name: "a large head blocks smaller jobs behind it",
                budget: 2,
                holders: vec![holder(1, 1)],
                waiters: vec![waiter(2, Agent, 10, 2), waiter(3, Agent, 20, 1)],
                dead: &[],
                expected: vec![],
            },
            Case {
                name: "cost 2 on budget 2 is admitted on a free queue",
                budget: 2,
                holders: vec![],
                waiters: vec![waiter(1, Agent, 10, 2)],
                dead: &[],
                expected: vec![Admit(Ticket(1))],
            },
            Case {
                name: "heads are admitted in order while they fit",
                budget: 3,
                holders: vec![],
                waiters: vec![
                    waiter(3, Agent, 30, 1),
                    waiter(1, Agent, 10, 1),
                    waiter(2, Agent, 20, 1),
                    waiter(4, Agent, 40, 1),
                ],
                dead: &[],
                expected: vec![Admit(Ticket(1)), Admit(Ticket(2)), Admit(Ticket(3))],
            },
            Case {
                name: "a dead holder is dropped and frees its points",
                budget: 1,
                holders: vec![holder(1, 1)],
                waiters: vec![waiter(2, Agent, 10, 1)],
                dead: &[1],
                expected: vec![Drop(Ticket(1)), Admit(Ticket(2))],
            },
            Case {
                name: "a dead waiter is dropped, never admitted",
                budget: 1,
                holders: vec![],
                waiters: vec![waiter(1, Person, 10, 1), waiter(2, Agent, 20, 1)],
                dead: &[1],
                expected: vec![Drop(Ticket(1)), Admit(Ticket(2))],
            },
            Case {
                name: "a kept record keeps its place without blocking the line",
                budget: 1,
                holders: vec![],
                waiters: vec![kept(1, 10, 2_000), waiter(2, Agent, 20, 1)],
                dead: &[1],
                expected: vec![Admit(Ticket(2))],
            },
            Case {
                name: "a kept record whose time ran out is dropped",
                budget: 1,
                holders: vec![holder(2, 1)],
                waiters: vec![kept(1, 10, 1_000)],
                dead: &[1],
                expected: vec![Drop(Ticket(1))],
            },
        ];

        for case in cases {
            let state = State {
                next_ticket: 100,
                holders: case.holders,
                waiters: case.waiters,
            };
            let live = state
                .holders
                .iter()
                .map(|holder| holder.ticket)
                .chain(state.waiters.iter().map(|waiter| waiter.ticket))
                .filter(|ticket| !case.dead.contains(&ticket.0))
                .collect();
            let decisions = admit(&state, &live, NOW, BudgetPoints(case.budget));
            assert_eq!(decisions, case.expected, "{}", case.name);
        }
    }
}
