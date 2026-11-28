//! Record files, locks, the admission function.

mod admission;
mod home;

use std::collections::HashSet;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::model::{
    BudgetPoints, Class, Holder, Label, Liveness, Owner, Pid, Pool, Ticket, UnixMillis, WaitState,
    Waiter,
};

use admission::{Decision, admit};
pub use home::Home;
use home::{Locked, Snapshot};

/// The queue as a reader sees it: the live holders, the live waiters, and
/// the kept places that have not expired. Dead records are left out, not
/// removed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Line {
    pub holders: Vec<Holder>,
    pub waiting: Vec<Waiter>,
    pub kept: Vec<Kept>,
}

/// A kept place: the waiter record and when its place expires.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Kept {
    pub waiter: Waiter,
    pub until: UnixMillis,
}

/// What one read of the queue found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reading {
    Line(Line),
    /// Another process held `state.lock` for the whole read.
    Busy,
}

/// Reads the line without writing any file. `state.lock` is held, shared,
/// only while the records are read, and never for long enough to wait on it.
pub fn read_line(now: UnixMillis) -> anyhow::Result<Reading> {
    let snapshot = match home::peek()? {
        home::Peek::Nothing => return Ok(Reading::Line(Line::default())),
        home::Peek::Busy => return Ok(Reading::Busy),
        home::Peek::Records(snapshot) => snapshot,
    };
    let live = live_set(&snapshot);
    let mut line = Line::default();
    for record in snapshot.records {
        match record {
            Record::Holder(holder) if live.contains(&holder.ticket) => line.holders.push(holder),
            Record::Waiter(waiter) => match waiter.state {
                WaitState::Waiting if live.contains(&waiter.ticket) => line.waiting.push(waiter),
                WaitState::Kept { until } if until > now => line.kept.push(Kept { waiter, until }),
                WaitState::Waiting | WaitState::Kept { .. } => {}
            },
            Record::Holder(_) => {}
        }
    }
    Ok(Reading::Line(line))
}

/// The order of the line: a person's commands before an agent's, then
/// arrival.
pub fn place_in_line(waiter: &Waiter) -> (Class, Ticket) {
    (waiter.owner.class(), waiter.ticket)
}

const KEEP_PLACE_FOR: Duration = Duration::from_secs(10 * 60);

/// The content of one file in `live/`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "record", rename_all = "kebab-case")]
pub enum Record {
    Holder(Holder),
    Waiter(Waiter),
}

impl Record {
    pub fn ticket(&self) -> Ticket {
        match self {
            Record::Holder(holder) => holder.ticket,
            Record::Waiter(waiter) => waiter.ticket,
        }
    }
}

pub struct Request {
    pub points: BudgetPoints,
    pub owner: Owner,
    pub cwd: PathBuf,
    pub command: Vec<String>,
}

/// A ticket and the locked record file that keeps it alive.
pub struct Place {
    pub ticket: Ticket,
    pub lock: File,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Turn {
    Admitted(Share),
    /// `rounds` is how many full budgets of points wait ahead in the line;
    /// at 0 the next slot that frees is this waiter's.
    Waiting {
        rounds: u32,
    },
}

pub enum Waited {
    Admitted(Place, Share),
    /// `--max-wait` ran out. A call with the same owner, folder and command
    /// takes the place back until then.
    Kept {
        until: UnixMillis,
    },
}

/// The points a holder took, out of the budget it was admitted against.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Share {
    pub points: BudgetPoints,
    pub budget: BudgetPoints,
}

pub struct Queue {
    home: Home,
    budget: BudgetPoints,
}

impl Queue {
    pub fn new(home: Home, budget: BudgetPoints) -> Self {
        Self { home, budget }
    }

    /// Takes back a kept place with the same owner, cwd and command, or joins
    /// the end of the line.
    pub fn join(&self, request: &Request) -> anyhow::Result<(Place, Turn)> {
        let locked = self.home.lock()?;
        let now = now();
        let mut snapshot = locked.read()?;
        let kept = snapshot
            .waiters()
            .filter(|waiter| {
                matches!(waiter.state, WaitState::Kept { until } if until > now)
                    && waiter.owner == request.owner
                    && waiter.cwd == request.cwd
                    && waiter.command == request.command
            })
            .min_by_key(|waiter| waiter.ticket);
        let waiter = match kept {
            Some(kept) => Waiter {
                points: request.points,
                budget: self.budget,
                state: WaitState::Waiting,
                ..kept.clone()
            },
            None => Waiter {
                ticket: snapshot.next_ticket,
                pool: Pool("default".into()),
                points: request.points,
                budget: self.budget,
                owner: request.owner.clone(),
                cwd: request.cwd.clone(),
                command: request.command.clone(),
                since: now,
                state: WaitState::Waiting,
            },
        };
        let ticket = waiter.ticket;
        let record = Record::Waiter(waiter);
        let mut place = Place {
            ticket,
            lock: locked.write(&record)?,
        };
        snapshot.records.retain(|record| record.ticket() != ticket);
        snapshot.records.push(record);
        snapshot.locked.insert(ticket);
        let turn = self.pass(&locked, &snapshot, &mut place, now)?;
        Ok((place, turn))
    }

    pub fn poll(&self, place: &mut Place) -> anyhow::Result<Turn> {
        let locked = self.home.lock()?;
        let snapshot = locked.read()?;
        self.pass(&locked, &snapshot, place, now())
    }

    /// For a waiter at `--max-wait`: admitted, when a last pass let it in.
    /// Otherwise its record is kept, unlocked, for `KEEP_PLACE_FOR`.
    pub fn give_up(&self, mut place: Place) -> anyhow::Result<Waited> {
        let locked = self.home.lock()?;
        let now = now();
        let snapshot = locked.read()?;
        if let Turn::Admitted(share) = self.pass(&locked, &snapshot, &mut place, now)? {
            return Ok(Waited::Admitted(place, share));
        }
        let waiter = snapshot.waiter(place.ticket)?;
        let until = UnixMillis(now.0 + KEEP_PLACE_FOR.as_millis() as u64);
        locked.write(&Record::Waiter(Waiter {
            state: WaitState::Kept { until },
            ..waiter.clone()
        }))?;
        Ok(Waited::Kept { until })
    }

    /// Drops the dead records, and turns the caller's record into a holder
    /// when the admission function admits it. Only the waiter itself does
    /// that: its new record is locked before it replaces the old one, and only
    /// the waiter's process can keep that lock. A place whose record file was
    /// removed or replaced has ended.
    fn pass(
        &self,
        locked: &Locked,
        snapshot: &Snapshot,
        place: &mut Place,
        now: UnixMillis,
    ) -> anyhow::Result<Turn> {
        if !self.home.holds_file(place.ticket, &place.lock) {
            return Err(lost(place.ticket));
        }
        let mut turn = None;
        let pass = admit(&snapshot.records, &live_set(snapshot), now, self.budget);
        for decision in &pass.decisions {
            match decision {
                Decision::Drop(ticket) => locked.remove(*ticket),
                &Decision::Admit(ticket, points) if ticket == place.ticket => {
                    let waiter = snapshot.waiter(ticket)?;
                    let holder = Holder {
                        ticket,
                        pool: waiter.pool.clone(),
                        points,
                        budget: waiter.budget,
                        pid: Pid(std::process::id()),
                        owner: waiter.owner.clone(),
                        label: label(&waiter.command),
                        since: now,
                        liveness: Liveness::Lock,
                    };
                    place.lock = locked.write(&Record::Holder(holder))?;
                    turn = Some(Turn::Admitted(Share {
                        points,
                        budget: pass.budget,
                    }));
                }
                Decision::Admit(..) => {}
            }
        }
        if let Some(turn) = turn {
            return Ok(turn);
        }
        snapshot.waiter(place.ticket)?;
        let ahead = pass
            .points_ahead
            .iter()
            .find(|(ticket, _)| *ticket == place.ticket)
            .map_or(0, |(_, ahead)| *ahead);
        Ok(Turn::Waiting {
            rounds: ahead / pass.budget.0.max(1),
        })
    }
}

impl Snapshot {
    fn waiters(&self) -> impl Iterator<Item = &Waiter> {
        self.records.iter().filter_map(|record| match record {
            Record::Waiter(waiter) => Some(waiter),
            Record::Holder(_) => None,
        })
    }

    fn waiter(&self, ticket: Ticket) -> anyhow::Result<&Waiter> {
        self.waiters()
            .find(|waiter| waiter.ticket == ticket)
            .ok_or_else(|| lost(ticket))
    }
}

fn lost(ticket: Ticket) -> anyhow::Error {
    anyhow::anyhow!(
        "the queue lost ticket {}: its record was removed or damaged; run the command again",
        ticket.0
    )
}

fn live_set(snapshot: &Snapshot) -> HashSet<Ticket> {
    let held = snapshot.records.iter().filter_map(|record| match record {
        // `hold` arrives in v0.2; nothing writes these records before then.
        Record::Holder(Holder {
            ticket,
            liveness: Liveness::Pid(_) | Liveness::Compose(_),
            ..
        }) => Some(*ticket),
        _ => None,
    });
    snapshot.locked.iter().copied().chain(held).collect()
}

fn now() -> UnixMillis {
    let since_epoch = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    UnixMillis(since_epoch.as_millis() as u64)
}

fn label(command: &[String]) -> Label {
    let program = command.first().map(String::as_str).unwrap_or_default();
    let name = Path::new(program)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| program.to_owned());
    Label::Command(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{AgentKind, AgentSession};

    fn queue() -> (tempfile::TempDir, Queue) {
        let folder = tempfile::tempdir().expect("a temporary folder");
        let home = Home::at(folder.path().join("home")).expect("a queue folder");
        (folder, Queue::new(home, BudgetPoints(2)))
    }

    fn waiter(ticket: u64, command: &str) -> Waiter {
        Waiter {
            ticket: Ticket(ticket),
            pool: Pool("default".into()),
            points: BudgetPoints(1),
            budget: BudgetPoints(2),
            owner: Owner {
                agent: Some(AgentSession {
                    pid: Pid(7),
                    started_at: UnixMillis(0),
                    kind: AgentKind::Claude,
                }),
                worktree: None,
            },
            cwd: PathBuf::from("/repo"),
            command: vec![command.into()],
            since: UnixMillis(0),
            state: WaitState::Waiting,
        }
    }

    #[test]
    fn a_pass_ends_a_place_whose_record_another_call_wrote() {
        let (_folder, queue) = queue();
        let locked = queue.home.lock().expect("state.lock");
        let mut place = Place {
            ticket: Ticket(0),
            lock: locked
                .write(&Record::Waiter(waiter(0, "slow")))
                .expect("a record"),
        };
        locked.remove(Ticket(0));
        let _other = locked
            .write(&Record::Waiter(waiter(0, "fast")))
            .expect("a second call's record");

        let snapshot = locked.read().expect("a read");
        let error = queue
            .pass(&locked, &snapshot, &mut place, UnixMillis(10))
            .expect_err("the place lost its record");
        assert_eq!(
            format!("{error:#}"),
            "the queue lost ticket 0: its record was removed or damaged; run the command again"
        );

        let after = locked.read().expect("a second read");
        assert_eq!(after.waiters().count(), 1, "the other record is untouched");
    }
}
