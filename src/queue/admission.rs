//! The admission function: which records leave the queue, and which waiters
//! take their points. It reads no file and no clock, so a table of cases
//! covers it.

use std::collections::HashSet;

use crate::model::{BudgetPoints, Ticket, UnixMillis, WaitState};

use super::Record;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    /// The record's process is gone, or its kept place ran out.
    Drop(Ticket),
    /// The waiter takes these points and becomes a holder.
    Admit(Ticket, BudgetPoints),
}

/// The decisions of one pass, and the budget it admitted against.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pass {
    pub budget: BudgetPoints,
    pub decisions: Vec<Decision>,
    /// Each waiter left in the line, with the points of the waiters ahead of
    /// it.
    pub waiting: Vec<(Ticket, u32)>,
}

/// `live` holds the tickets whose process still keeps its lock. A kept waiter
/// has no process: it keeps its place until `until` but blocks no one, since
/// nobody is there to run.
///
/// The budget belongs to the machine, not to one caller: the pass admits
/// against the smallest budget among the caller and the live records.
pub fn admit(
    records: &[Record],
    live: &HashSet<Ticket>,
    now: UnixMillis,
    caller: BudgetPoints,
) -> Pass {
    let mut decisions = Vec::new();
    let mut budget = caller;
    let mut used = 0;
    let mut line = Vec::new();
    for record in records {
        match record {
            Record::Holder(holder) if live.contains(&holder.ticket) => {
                used += holder.points.0;
                budget = budget.min(holder.budget);
            }
            Record::Waiter(waiter) => match waiter.state {
                WaitState::Waiting if live.contains(&waiter.ticket) => {
                    budget = budget.min(waiter.budget);
                    line.push(waiter);
                }
                WaitState::Kept { until } if until > now => {}
                WaitState::Waiting | WaitState::Kept { .. } => {
                    decisions.push(Decision::Drop(waiter.ticket));
                }
            },
            Record::Holder(holder) => decisions.push(Decision::Drop(holder.ticket)),
        }
    }
    line.sort_by_key(|waiter| (waiter.owner.class(), waiter.ticket));

    let mut waiting = Vec::new();
    let mut ahead = 0;
    for waiter in line {
        let points = waiter.points.min(budget);
        if waiting.is_empty() && used + points.0 <= budget.0 {
            used += points.0;
            decisions.push(Decision::Admit(waiter.ticket, points));
        } else {
            waiting.push((waiter.ticket, ahead));
            ahead += points.0;
        }
    }
    Pass {
        budget,
        decisions,
        waiting,
    }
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
    /// The budget of every record unless a case sets one: above every
    /// caller's, so the caller's budget decides.
    const LARGE: BudgetPoints = BudgetPoints(100);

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
            budget: LARGE,
            pid: Pid(9),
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
            budget: LARGE,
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
                expected: vec![Admit(Ticket(1), BudgetPoints(1))],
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
                expected: vec![Admit(Ticket(2), BudgetPoints(1))],
            },
            Case {
                name: "agents keep first-come order by ticket, even after the clock stepped back",
                budget: 1,
                holders: vec![],
                waiters: vec![waiter(1, Agent, 20, 1), waiter(2, Agent, 10, 1)],
                dead: &[],
                expected: vec![Admit(Ticket(1), BudgetPoints(1))],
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
                expected: vec![Admit(Ticket(1), BudgetPoints(2))],
            },
            Case {
                name: "a cost above the budget takes the whole budget",
                budget: 2,
                holders: vec![],
                waiters: vec![waiter(1, Agent, 10, 5)],
                dead: &[],
                expected: vec![Admit(Ticket(1), BudgetPoints(2))],
            },
            Case {
                name: "a caller with a larger budget cannot admit past a live holder's smaller one",
                budget: 8,
                holders: vec![Holder {
                    budget: BudgetPoints(1),
                    ..holder(1, 1)
                }],
                waiters: vec![waiter(2, Agent, 10, 1)],
                dead: &[],
                expected: vec![],
            },
            Case {
                name: "a live waiter's smaller budget bounds the pass too",
                budget: 8,
                holders: vec![holder(1, 1)],
                waiters: vec![
                    waiter(2, Agent, 10, 1),
                    Waiter {
                        budget: BudgetPoints(2),
                        ..waiter(3, Agent, 20, 1)
                    },
                ],
                dead: &[],
                expected: vec![Admit(Ticket(2), BudgetPoints(1))],
            },
            Case {
                name: "a cost above a smaller live budget takes that whole budget",
                budget: 8,
                holders: vec![],
                waiters: vec![Waiter {
                    budget: BudgetPoints(2),
                    ..waiter(1, Agent, 10, 4)
                }],
                dead: &[],
                expected: vec![Admit(Ticket(1), BudgetPoints(2))],
            },
            Case {
                name: "the budget of a dead or kept record does not count",
                budget: 2,
                holders: vec![Holder {
                    budget: BudgetPoints(1),
                    ..holder(1, 1)
                }],
                waiters: vec![
                    Waiter {
                        budget: BudgetPoints(1),
                        ..kept(2, 10, 2_000)
                    },
                    waiter(3, Agent, 20, 2),
                ],
                dead: &[1, 2],
                expected: vec![Drop(Ticket(1)), Admit(Ticket(3), BudgetPoints(2))],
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
                expected: vec![
                    Admit(Ticket(1), BudgetPoints(1)),
                    Admit(Ticket(2), BudgetPoints(1)),
                    Admit(Ticket(3), BudgetPoints(1)),
                ],
            },
            Case {
                name: "a dead holder is dropped and frees its points",
                budget: 1,
                holders: vec![holder(1, 1)],
                waiters: vec![waiter(2, Agent, 10, 1)],
                dead: &[1],
                expected: vec![Drop(Ticket(1)), Admit(Ticket(2), BudgetPoints(1))],
            },
            Case {
                name: "a dead waiter is dropped, never admitted",
                budget: 1,
                holders: vec![],
                waiters: vec![waiter(1, Person, 10, 1), waiter(2, Agent, 20, 1)],
                dead: &[1],
                expected: vec![Drop(Ticket(1)), Admit(Ticket(2), BudgetPoints(1))],
            },
            Case {
                name: "a kept record keeps its place without blocking the line",
                budget: 1,
                holders: vec![],
                waiters: vec![kept(1, 10, 2_000), waiter(2, Agent, 20, 1)],
                dead: &[1],
                expected: vec![Admit(Ticket(2), BudgetPoints(1))],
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
            let records: Vec<_> = case
                .holders
                .into_iter()
                .map(Record::Holder)
                .chain(case.waiters.into_iter().map(Record::Waiter))
                .collect();
            let live = records
                .iter()
                .map(Record::ticket)
                .filter(|ticket| !case.dead.contains(&ticket.0))
                .collect();
            let decisions = admit(&records, &live, NOW, BudgetPoints(case.budget)).decisions;
            assert_eq!(decisions, case.expected, "{}", case.name);
        }
    }

    #[test]
    fn each_waiter_left_in_line_knows_the_points_ahead_of_it() {
        let records = [
            Record::Holder(holder(1, 2)),
            Record::Waiter(waiter(2, Class::Agent, 10, 1)),
            Record::Waiter(waiter(3, Class::Agent, 20, 3)),
            Record::Waiter(waiter(4, Class::Agent, 30, 1)),
        ];
        let live = records.iter().map(Record::ticket).collect();
        let pass = admit(&records, &live, NOW, BudgetPoints(2));
        // A cost above the budget counts as the whole budget.
        let expected = [(Ticket(2), 0), (Ticket(3), 1), (Ticket(4), 3)];
        assert_eq!(pass.waiting, expected);
    }
}
