//! The queue's folder: `state.json`, `state.lock`, and one liveness file per
//! ticket in `live/`.

use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::ErrorKind;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use rustix::fs::{FlockOperation, flock};

use crate::model::Ticket;

use super::State;

pub struct Home {
    root: PathBuf,
}

impl Home {
    /// `HOGTOP_HOME`, else a per-user folder on a local file system. Creates it
    /// with mode 0700 and refuses a folder another user owns.
    pub fn locate() -> anyhow::Result<Self> {
        let root = std::env::var_os("HOGTOP_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(default_root);
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(root.join("live"))
            .with_context(|| format!("cannot create {}", root.display()))?;
        let owner = fs::metadata(&root)?.uid();
        if owner != rustix::process::getuid().as_raw() {
            bail!("{} belongs to another user", root.display());
        }
        Ok(Self { root })
    }

    pub fn state_path(&self) -> PathBuf {
        self.root.join("state.json")
    }

    fn live_path(&self, ticket: Ticket) -> PathBuf {
        self.root.join("live").join(ticket.0.to_string())
    }

    /// Runs `change` on the state while holding `state.lock`, and writes the
    /// state back when it changed.
    pub fn update<T>(
        &self,
        change: impl FnOnce(&mut State) -> anyhow::Result<T>,
    ) -> anyhow::Result<T> {
        let lock = open_private(&self.root.join("state.lock"))?;
        flock(&lock, FlockOperation::LockExclusive).context("cannot lock state.lock")?;
        let path = self.state_path();
        let before = read_state(&path)?;
        let mut state = before.clone();
        let out = change(&mut state)?;
        if state != before {
            let temporary = self.root.join("state.json.tmp");
            fs::write(&temporary, serde_json::to_vec(&state)?)?;
            fs::rename(&temporary, &path)?;
        }
        Ok(out)
    }

    /// Opens the ticket's liveness file and locks it. Every process that
    /// inherits the returned file keeps the ticket alive.
    pub fn take_live(&self, ticket: Ticket) -> anyhow::Result<File> {
        let file = open_private(&self.live_path(ticket))?;
        flock(&file, FlockOperation::NonBlockingLockExclusive)
            .with_context(|| format!("ticket {} is held by another process", ticket.0))?;
        Ok(file)
    }

    /// A ticket is live while some process keeps the lock on its file. Any
    /// error other than a free lock counts as live, so a doubt never admits
    /// more than the budget.
    pub fn is_live(&self, ticket: Ticket) -> bool {
        match File::open(self.live_path(ticket)) {
            Ok(file) => flock(&file, FlockOperation::NonBlockingLockExclusive).is_err(),
            Err(error) => error.kind() != ErrorKind::NotFound,
        }
    }

    pub fn remove_live(&self, ticket: Ticket) {
        // A file left behind costs nothing: the next owner of the ticket reuses it.
        let _ = fs::remove_file(self.live_path(ticket));
    }
}

fn default_root() -> PathBuf {
    let per_user = if cfg!(target_os = "macos") {
        std::env::var_os("TMPDIR")
    } else {
        std::env::var_os("XDG_RUNTIME_DIR")
    };
    match per_user {
        Some(folder) => PathBuf::from(folder).join("hogtop"),
        None => PathBuf::from(format!(
            "/tmp/hogtop-{}",
            rustix::process::getuid().as_raw()
        )),
    }
}

fn open_private(path: &Path) -> anyhow::Result<File> {
    OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(path)
        .with_context(|| format!("cannot open {}", path.display()))
}

fn read_state(path: &Path) -> anyhow::Result<State> {
    match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .with_context(|| format!("cannot read {}", path.display())),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(State::default()),
        Err(error) => Err(error).with_context(|| format!("cannot read {}", path.display())),
    }
}
