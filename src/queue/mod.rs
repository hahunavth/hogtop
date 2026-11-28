//! State file, locks, the admission function.
//!
//! Every call locks `state.lock`, runs one pass (drop dead records, admit the
//! heads that fit), and answers from the result. Any caller's pass can admit
//! any waiter: the waiter finds itself among the holders on its next poll.

mod admission;
mod home;

use std::collections::HashSet;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::bail;
use serde::{Deserialize, Serialize};

use crate::model::{
    BudgetPoints, Holder, Label, Liveness, Owner, Pool, Ticket, UnixMillis, WaitState, Waiter,
};

pub use admission::{Decision, admit};
pub use home::Home;

/// How long a waiter that reached `--max-wait` keeps its place.
pub const KEEP_PLACE_FOR: Duration = Duration::from_secs(10 * 60);

/// The content of `state.json`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct State {
    pub next_ticket: u64,
    pub holders: Vec<Holder>,
    pub waiters: Vec<Waiter>,
}

impl State {
    fn apply(&mut self, decision: Decision, now: UnixMillis) {
        match decision {
            Decision::Drop(ticket) => {
                self.holders.retain(|holder| holder.ticket != ticket);
                self.waiters.retain(|waiter| waiter.ticket != ticket);
            }
            Decision::Admit(ticket) => {
                let Some(index) = self.waiters.iter().position(|w| w.ticket == ticket) else {
                    return;
                };
                let waiter = self.waiters.remove(index);
                self.holders.push(Holder {
                    ticket,
                    pool: waiter.pool,
                    points: waiter.points,
                    owner: waiter.owner,
                    label: label(&waiter.command),
                    since: now,
                    liveness: Liveness::Lock,
                });
            }
        }
    }

    fn turn(&self, ticket: Ticket) -> anyhow::Result<Turn> {
        if self.holders.iter().any(|holder| holder.ticket == ticket) {
            Ok(Turn::Admitted)
        } else if self.waiters.iter().any(|waiter| waiter.ticket == ticket) {
            Ok(Turn::Waiting)
        } else {
            bail!("the queue lost ticket {}", ticket.0)
        }
    }
}

/// What a caller asks the queue for.
pub struct Request {
    pub points: BudgetPoints,
    pub owner: Owner,
    pub cwd: PathBuf,
    pub command: Vec<String>,
}

/// A ticket and the locked liveness file that keeps its record alive.
pub struct Place {
    pub ticket: Ticket,
    pub lock: File,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Turn {
    Admitted,
    Waiting,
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
        self.home.update(|state| {
            let now = now();
            let kept = state
                .waiters
                .iter_mut()
                .filter(|waiter| {
                    matches!(waiter.state, WaitState::Kept { until } if until > now)
                        && waiter.owner == request.owner
                        && waiter.cwd == request.cwd
                        && waiter.command == request.command
                })
                .min_by_key(|waiter| waiter.ticket);
            let ticket = match kept {
                Some(waiter) => {
                    waiter.state = WaitState::Waiting;
                    waiter.points = request.points;
                    waiter.ticket
                }
                None => {
                    let ticket = Ticket(state.next_ticket);
                    state.next_ticket += 1;
                    state.waiters.push(Waiter {
                        ticket,
                        pool: Pool("default".into()),
                        points: request.points,
                        owner: request.owner.clone(),
                        cwd: request.cwd.clone(),
                        command: request.command.clone(),
                        since: now,
                        state: WaitState::Waiting,
                    });
                    ticket
                }
            };
            let lock = self.home.take_live(ticket)?;
            self.pass(state, now);
            Ok((Place { ticket, lock }, state.turn(ticket)?))
        })
    }

    pub fn poll(&self, place: &Place) -> anyhow::Result<Turn> {
        self.home.update(|state| {
            self.pass(state, now());
            state.turn(place.ticket)
        })
    }

    /// For a waiter at `--max-wait`: `Admitted` when a last pass let it in,
    /// else its record is kept for `KEEP_PLACE_FOR` and the answer is `Waiting`.
    pub fn give_up(&self, place: &Place) -> anyhow::Result<Turn> {
        self.home.update(|state| {
            let now = now();
            self.pass(state, now);
            let turn = state.turn(place.ticket)?;
            if turn == Turn::Waiting {
                let until = UnixMillis(now.0 + KEEP_PLACE_FOR.as_millis() as u64);
                for waiter in &mut state.waiters {
                    if waiter.ticket == place.ticket {
                        waiter.state = WaitState::Kept { until };
                    }
                }
            }
            Ok(turn)
        })
    }

    /// A pass after a holder's command ended, so the next head need not wait
    /// for its own poll to be admitted.
    pub fn release(&self) -> anyhow::Result<()> {
        self.home.update(|state| {
            self.pass(state, now());
            Ok(())
        })
    }

    fn pass(&self, state: &mut State, now: UnixMillis) {
        let live = self.live_set(state);
        for decision in admit(state, &live, now, self.budget) {
            if let Decision::Drop(ticket) = decision {
                self.home.remove_live(ticket);
            }
            state.apply(decision, now);
        }
    }

    fn live_set(&self, state: &State) -> HashSet<Ticket> {
        let holders = state.holders.iter().filter(|holder| match holder.liveness {
            Liveness::Lock => self.home.is_live(holder.ticket),
            // `hold` arrives in v0.2; nothing writes these records before then.
            Liveness::Pid(_) | Liveness::Compose(_) => true,
        });
        let waiters = state.waiters.iter().filter(|waiter| {
            waiter.state == WaitState::Waiting && self.home.is_live(waiter.ticket)
        });
        holders
            .map(|holder| holder.ticket)
            .chain(waiters.map(|waiter| waiter.ticket))
            .collect()
    }
}

fn now() -> UnixMillis {
    let since_epoch = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    UnixMillis(since_epoch.as_millis() as u64)
}

/// The tool a command runs, by the file name of its program.
fn label(command: &[String]) -> Label {
    let program = command.first().map(String::as_str).unwrap_or_default();
    let name = Path::new(program)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| program.to_owned());
    Label::Command(name)
}
