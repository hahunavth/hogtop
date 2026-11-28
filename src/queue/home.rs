use std::collections::HashSet;
use std::ffi::CString;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{BufReader, ErrorKind, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use anyhow::{Context, bail};
use rustix::fs::{FlockOperation, flock, fsync};
use rustix::io::Errno;

use crate::model::Ticket;

use super::Record;

pub struct Home {
    root: PathBuf,
}

pub struct Locked<'home> {
    home: &'home Home,
    _lock: File,
}

pub struct Snapshot {
    pub records: Vec<Record>,
    pub locked: HashSet<Ticket>,
    pub next_ticket: Ticket,
}

impl Home {
    /// `HOGTOP_HOME`, else a per-user folder. Creates it with mode 0700, and
    /// refuses a symbolic link, a folder another user owns, and a network file
    /// system.
    pub fn locate() -> anyhow::Result<Self> {
        let root = root();
        if let Some(parent) = root.parent() {
            DirBuilder::new()
                .recursive(true)
                .create(parent)
                .with_context(|| format!("cannot create {}", parent.display()))?;
        }
        create_own_folder(&root)?;
        refuse_network_file_system(&root)?;
        create_own_folder(&root.join("live"))?;
        Ok(Self { root })
    }

    fn record_path(&self, ticket: Ticket) -> PathBuf {
        self.root.join("live").join(format!("{}.json", ticket.0))
    }

    /// Whether `<ticket>:<fd>` names a slot this process holds: the
    /// descriptor is open on the ticket's record file, the same file by device
    /// and inode. A value left behind after the slot ended names a file that
    /// is gone or another one.
    pub fn holds(&self, held: &str) -> bool {
        let Some((ticket, fd)) = held.split_once(':') else {
            return false;
        };
        let (Ok(ticket), Ok(fd)) = (ticket.parse(), fd.parse()) else {
            return false;
        };
        // SAFETY: fstat only writes into `open`, and fails on a closed fd.
        let mut open: libc::stat = unsafe { std::mem::zeroed() };
        if unsafe { libc::fstat(fd, &mut open) } != 0 {
            return false;
        }
        fs::metadata(self.record_path(Ticket(ticket))).is_ok_and(|record| {
            record.dev() == open.st_dev as u64 && record.ino() == open.st_ino as u64
        })
    }

    /// Whether the ticket's record file is still the one `lock` holds, by
    /// device and inode. A pass removes a record without its process, so the
    /// file at a ticket can be one that another call wrote.
    pub fn holds_file(&self, ticket: Ticket, lock: &File) -> bool {
        let Ok(open) = lock.metadata() else {
            return false;
        };
        fs::metadata(self.record_path(ticket))
            .is_ok_and(|record| record.dev() == open.dev() && record.ino() == open.ino())
    }

    #[cfg(test)]
    pub(crate) fn at(root: PathBuf) -> anyhow::Result<Self> {
        create_own_folder(&root)?;
        create_own_folder(&root.join("live"))?;
        Ok(Self { root })
    }

    pub fn lock(&self) -> anyhow::Result<Locked<'_>> {
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .mode(0o600)
            .open(self.root.join("state.lock"))
            .context("cannot open state.lock")?;
        flock(&lock, FlockOperation::LockExclusive).context("cannot lock state.lock")?;
        Ok(Locked {
            home: self,
            _lock: lock,
        })
    }
}

impl Locked<'_> {
    pub fn read(&self) -> anyhow::Result<Snapshot> {
        read_live(&self.home.root.join("live"), Tidy::Remove)
    }

    /// Writes the record to a temporary file, locks and syncs it, and renames
    /// it over the ticket's file, so the record never shows unlocked or half
    /// written. The returned file holds the lock; dropping it leaves the
    /// record unlocked, as a kept place is.
    pub fn write(&self, record: &Record) -> anyhow::Result<File> {
        let path = self.home.record_path(record.ticket());
        let temporary = path.with_extension("tmp");
        let mut file = OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .mode(0o600)
            .open(&temporary)
            .with_context(|| format!("cannot open {}", temporary.display()))?;
        flock(&file, FlockOperation::NonBlockingLockExclusive)
            .with_context(|| format!("cannot lock {}", temporary.display()))?;
        file.write_all(&serde_json::to_vec(record)?)?;
        fsync(&file).with_context(|| format!("cannot sync {}", temporary.display()))?;
        fs::rename(&temporary, &path)
            .with_context(|| format!("cannot write {}", path.display()))?;
        Ok(file)
    }

    pub fn remove(&self, ticket: Ticket) {
        let _ = fs::remove_file(self.home.record_path(ticket));
    }
}

/// What one read of the queue found.
pub enum Peek {
    /// No pass has run yet: there is no queue folder or no `state.lock`.
    Nothing,
    /// Another process held `state.lock` for the whole read.
    Busy,
    Records(Snapshot),
}

/// Reads the records under a shared lock on `state.lock`, so no pass runs
/// meanwhile, and changes no file: a damaged record or a temporary file stays
/// for the next pass to remove. The lock is tried without blocking, so a view
/// never waits on a pass.
pub fn peek() -> anyhow::Result<Peek> {
    let root = root();
    match fs::symlink_metadata(&root) {
        Ok(found) => check_own_folder(&root, &found)?,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Peek::Nothing),
        Err(error) => {
            return Err(error).with_context(|| format!("cannot read {}", root.display()));
        }
    }
    refuse_network_file_system(&root)?;
    let lock = match File::open(root.join("state.lock")) {
        Ok(lock) => lock,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Peek::Nothing),
        Err(error) => return Err(error).context("cannot open state.lock"),
    };
    if !lock_shared(&lock)? {
        return Ok(Peek::Busy);
    }
    let live = root.join("live");
    let found =
        fs::symlink_metadata(&live).with_context(|| format!("cannot read {}", live.display()))?;
    check_own_folder(&live, &found)?;
    read_live(&live, Tidy::Leave).map(Peek::Records)
}

/// How often the view tries the shared lock before it calls the queue busy.
const PEEK_TRIES: u32 = 3;
const PEEK_PAUSE: Duration = Duration::from_millis(5);

fn lock_shared(lock: &File) -> anyhow::Result<bool> {
    let mut tries = 0;
    loop {
        match flock(lock, FlockOperation::NonBlockingLockShared) {
            Ok(()) => return Ok(true),
            Err(Errno::WOULDBLOCK) if tries < PEEK_TRIES => {
                tries += 1;
                thread::sleep(PEEK_PAUSE);
            }
            Err(Errno::WOULDBLOCK) => return Ok(false),
            Err(error) => return Err(error).context("cannot lock state.lock"),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tidy {
    Remove,
    Leave,
}

fn read_live(live: &Path, tidy: Tidy) -> anyhow::Result<Snapshot> {
    let mut snapshot = Snapshot {
        records: Vec::new(),
        locked: HashSet::new(),
        next_ticket: Ticket(0),
    };
    let entries = fs::read_dir(live).with_context(|| format!("cannot read {}", live.display()))?;
    for entry in entries {
        let path = entry?.path();
        match file_kind(&path) {
            Some(FileKind::Record(ticket)) => {
                snapshot.next_ticket = snapshot.next_ticket.max(Ticket(ticket.0 + 1));
                match read_record(&path, ticket) {
                    Ok((record, locked)) => {
                        if locked {
                            snapshot.locked.insert(ticket);
                        }
                        snapshot.records.push(record);
                    }
                    Err(error) if tidy == Tidy::Remove => {
                        eprintln!("hogtop: dropping {}: {error:#}", path.display());
                        let _ = fs::remove_file(&path);
                    }
                    Err(_) => {}
                }
            }
            Some(FileKind::Temporary) if tidy == Tidy::Remove => {
                let _ = fs::remove_file(&path);
            }
            Some(FileKind::Temporary) | None => {}
        }
    }
    Ok(snapshot)
}

enum FileKind {
    Record(Ticket),
    Temporary,
}

fn file_kind(path: &Path) -> Option<FileKind> {
    let ticket = path.file_stem()?.to_str()?.parse().ok().map(Ticket)?;
    match path.extension()?.to_str()? {
        "json" => Some(FileKind::Record(ticket)),
        "tmp" => Some(FileKind::Temporary),
        _ => None,
    }
}

fn read_record(path: &Path, ticket: Ticket) -> anyhow::Result<(Record, bool)> {
    let file = File::open(path)?;
    let locked = flock(&file, FlockOperation::NonBlockingLockExclusive).is_err();
    let record: Record = serde_json::from_reader(BufReader::new(&file)).context("not a record")?;
    if record.ticket() != ticket {
        bail!("it holds the record of ticket {}", record.ticket().0);
    }
    Ok((record, locked))
}

/// Creates the folder, or checks the one already there without following a
/// link, so a link planted at a shared path such as `/tmp/hogtop-<uid>` cannot
/// lead the queue into another user's folder.
fn create_own_folder(path: &Path) -> anyhow::Result<()> {
    match DirBuilder::new().mode(0o700).create(path) {
        Err(error) if error.kind() != ErrorKind::AlreadyExists => {
            return Err(error).with_context(|| format!("cannot create {}", path.display()));
        }
        _ => {}
    }
    let found =
        fs::symlink_metadata(path).with_context(|| format!("cannot read {}", path.display()))?;
    check_own_folder(path, &found)
}

fn check_own_folder(path: &Path, found: &fs::Metadata) -> anyhow::Result<()> {
    if found.file_type().is_symlink() {
        bail!("{} is a symbolic link", path.display());
    }
    if !found.is_dir() {
        bail!("{} is not a folder", path.display());
    }
    if found.uid() != rustix::process::getuid().as_raw() {
        bail!("{} belongs to another user", path.display());
    }
    Ok(())
}

/// `flock` on a network file system does not see the locks of other machines,
/// and on some it fails or is emulated, so the budget could be overrun.
fn refuse_network_file_system(path: &Path) -> anyhow::Result<()> {
    let c_path = CString::new(path.as_os_str().as_bytes())?;
    // SAFETY: statfs reads the path and only writes into `found`.
    let mut found: libc::statfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statfs(c_path.as_ptr(), &mut found) } != 0 {
        return Err(std::io::Error::last_os_error())
            .with_context(|| format!("cannot read the file system of {}", path.display()));
    }
    if let Some(kind) = network_file_system(&found) {
        bail!(
            "{} is on a network file system ({kind}), where flock cannot hold the budget; set HOGTOP_HOME to a local folder",
            path.display()
        );
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn network_file_system(found: &libc::statfs) -> Option<&'static str> {
    // The magic numbers of `statfs(2)`. The field's width differs between
    // targets; the low 32 bits hold the number on all of them.
    match found.f_type as u32 {
        0x6969 => Some("nfs"),
        0x517B => Some("smb"),
        0xFF53_4D42 => Some("cifs"),
        0xFE53_4D42 => Some("smb2"),
        _ => None,
    }
}

#[cfg(not(target_os = "linux"))]
fn network_file_system(found: &libc::statfs) -> Option<&'static str> {
    // SAFETY: the kernel writes a NUL-terminated name into the array.
    let name = unsafe { std::ffi::CStr::from_ptr(found.f_fstypename.as_ptr()) };
    ["nfs", "smbfs", "afpfs", "webdav"]
        .into_iter()
        .find(|kind| name.to_bytes() == kind.as_bytes())
}

fn root() -> PathBuf {
    std::env::var_os("HOGTOP_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(default_root)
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

#[cfg(test)]
mod tests {
    use super::*;

    fn file_system(kind: &str) -> libc::statfs {
        // SAFETY: statfs is a plain C struct; all zeroes is a valid value.
        let mut found: libc::statfs = unsafe { std::mem::zeroed() };
        #[cfg(target_os = "linux")]
        {
            found.f_type = match kind {
                "nfs" => 0x6969,
                "cifs" => 0xFF53_4D42_u32 as _,
                _ => 0xEF53,
            };
        }
        #[cfg(not(target_os = "linux"))]
        for (to, from) in found.f_fstypename.iter_mut().zip(kind.bytes()) {
            *to = from as _;
        }
        found
    }

    #[test]
    fn network_file_systems_are_told_from_local_ones() {
        assert_eq!(network_file_system(&file_system("nfs")), Some("nfs"));
        #[cfg(target_os = "linux")]
        assert_eq!(network_file_system(&file_system("cifs")), Some("cifs"));
        assert_eq!(network_file_system(&file_system("apfs")), None);
    }
}
