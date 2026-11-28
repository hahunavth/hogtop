//! Containers from the Docker Engine API over its Unix socket.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, anyhow, bail};
use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::model::{Bytes, ComposeProject, ContainerId, DockerVm, UnixMillis};

use super::http;

const PROJECT_LABEL: &str = "com.docker.compose.project";
const WORKING_DIR_LABEL: &str = "com.docker.compose.project.working_dir";

/// A running container as one sample sees it.
#[derive(Clone, Debug, PartialEq)]
pub struct Container {
    pub id: ContainerId,
    pub project: Option<ComposeProject>,
    /// The folder `docker compose` ran in, on the host.
    pub working_dir: Option<PathBuf>,
    /// When it last started (`State.StartedAt`), or when it was created if the
    /// engine did not say.
    pub started_at: UnixMillis,
    /// Percent of one core since the previous read; 0 on the first read.
    pub cpu_percent: f32,
    pub resident: Bytes,
    /// Processes inside the container.
    pub processes: u32,
}

/// Where to look for the engine's socket, in order: `DOCKER_HOST`, the current
/// Docker context (`DOCKER_CONTEXT`, else `currentContext` in `config.json`),
/// then `/var/run/docker.sock`, which the Docker CLI's `default` context uses,
/// then the sockets OrbStack and Docker Desktop keep in the home folder. An
/// endpoint that is not a Unix socket (`tcp://`, `ssh://`) is skipped, because
/// hogtop observes this machine.
pub fn socket_candidates(
    docker_host: Option<&str>,
    docker_context: Option<&str>,
    docker_config: &Path,
    home: &Path,
) -> Vec<PathBuf> {
    let mut candidates: Vec<PathBuf> = docker_host
        .and_then(unix_path)
        .into_iter()
        .chain(context_socket(docker_context, docker_config))
        .collect();
    candidates.extend([
        PathBuf::from("/var/run/docker.sock"),
        home.join(".orbstack/run/docker.sock"),
        home.join(".docker/run/docker.sock"),
    ]);
    candidates
}

/// The candidates of this process's environment.
pub fn default_socket_candidates() -> Vec<PathBuf> {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    let docker_config = std::env::var_os("DOCKER_CONFIG")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".docker"));
    let docker_host = std::env::var("DOCKER_HOST").ok();
    let docker_context = std::env::var("DOCKER_CONTEXT").ok();
    socket_candidates(
        docker_host.as_deref(),
        docker_context.as_deref(),
        &docker_config,
        &home,
    )
}

/// The first candidate that accepts a connection by `deadline`. A socket file
/// that a stopped engine left behind refuses it, so the next candidate gets a turn.
pub fn find_socket(candidates: &[PathBuf], deadline: Instant) -> anyhow::Result<PathBuf> {
    let mut tried = Vec::new();
    let mut any_timed_out = false;
    for candidate in candidates {
        match http::connect(candidate, deadline) {
            Ok(_) => return Ok(candidate.clone()),
            Err(error) => {
                any_timed_out |= http::timed_out(&error);
                tried.push(format!("{} ({})", candidate.display(), error.root_cause()));
            }
        }
    }
    let message = format!("no Docker engine answered at {}", tried.join(", "));
    Err(if any_timed_out {
        anyhow::Error::new(http::TimedOut).context(message)
    } else {
        anyhow!(message)
    })
}

fn unix_path(host: &str) -> Option<PathBuf> {
    host.strip_prefix("unix://").map(PathBuf::from)
}

/// The socket of the current context, from the context's `meta.json`, which
/// lives in a folder named by the SHA-256 of the context name. As in the
/// Docker CLI, `DOCKER_CONTEXT` names the context before `currentContext` in
/// `config.json` does.
fn context_socket(docker_context: Option<&str>, docker_config: &Path) -> Option<PathBuf> {
    #[derive(Deserialize)]
    struct Config {
        #[serde(rename = "currentContext")]
        current_context: Option<String>,
    }
    #[derive(Deserialize)]
    struct Meta {
        #[serde(rename = "Endpoints")]
        endpoints: HashMap<String, Endpoint>,
    }
    #[derive(Deserialize)]
    struct Endpoint {
        #[serde(rename = "Host")]
        host: Option<String>,
    }

    let current_context = || {
        let config = std::fs::read(docker_config.join("config.json")).ok()?;
        serde_json::from_slice::<Config>(&config)
            .ok()?
            .current_context
    };
    let name = docker_context
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .or_else(current_context)
        .filter(|name| name != "default")?;
    let digest: String = Sha256::digest(name.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let meta_path = docker_config
        .join("contexts/meta")
        .join(digest)
        .join("meta.json");
    let meta: Meta = serde_json::from_slice(&std::fs::read(meta_path).ok()?).ok()?;
    unix_path(meta.endpoints.get("docker")?.host.as_deref()?)
}

/// Parses `GET /containers/json`.
pub fn parse_containers(body: &[u8]) -> anyhow::Result<Vec<Container>> {
    #[derive(Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct Listed {
        id: String,
        #[serde(default)]
        labels: Option<HashMap<String, String>>,
        created: u64,
    }
    let listed: Vec<Listed> = serde_json::from_slice(body).context("parsing /containers/json")?;
    Ok(listed
        .into_iter()
        .map(|listed| {
            let mut labels = listed.labels.unwrap_or_default();
            Container {
                id: ContainerId(listed.id),
                project: labels.remove(PROJECT_LABEL).map(ComposeProject),
                working_dir: labels.remove(WORKING_DIR_LABEL).map(PathBuf::from),
                started_at: UnixMillis(listed.created * 1000),
                cpu_percent: 0.0,
                resident: Bytes(0),
                processes: 0,
            }
        })
        .collect())
}

/// A container's CPU time since it started, and when the engine read it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CpuReading {
    /// Time since the Unix epoch.
    pub at: Duration,
    pub total: Duration,
}

/// One container's counters from `GET /containers/{id}/stats?stream=false&one-shot=true`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stats {
    /// From `cpu_stats` at `read`.
    pub cpu: CpuReading,
    /// From `precpu_stats` at `preread`. A one-shot read has none; an engine
    /// that ignores `one-shot` has one.
    pub precpu: Option<CpuReading>,
    /// Memory use without the inactive page cache, as `docker stats` shows it.
    pub resident: Bytes,
    pub processes: u32,
}

pub fn parse_stats(body: &[u8]) -> anyhow::Result<Stats> {
    #[derive(Deserialize)]
    struct Raw {
        read: String,
        #[serde(default)]
        preread: String,
        cpu_stats: CpuStats,
        #[serde(default)]
        precpu_stats: Option<CpuStats>,
        memory_stats: MemoryStats,
        #[serde(default)]
        pids_stats: PidsStats,
    }
    #[derive(Deserialize)]
    struct CpuStats {
        cpu_usage: CpuUsage,
    }
    #[derive(Deserialize)]
    struct CpuUsage {
        total_usage: u64,
    }
    #[derive(Deserialize)]
    struct MemoryStats {
        #[serde(default)]
        usage: u64,
        #[serde(default)]
        stats: HashMap<String, u64>,
    }
    #[derive(Deserialize, Default)]
    struct PidsStats {
        #[serde(default)]
        current: u32,
    }
    let raw: Raw = serde_json::from_slice(body).context("parsing container stats")?;
    // cgroup v2 names it inactive_file, cgroup v1 total_inactive_file.
    let inactive = ["inactive_file", "total_inactive_file"]
        .iter()
        .find_map(|key| raw.memory_stats.stats.get(*key))
        .copied()
        .unwrap_or(0);
    let at = parse_utc(&raw.read).with_context(|| format!("bad read time {:?}", raw.read))?;
    let reading = |at: Duration, stats: &CpuStats| CpuReading {
        at,
        total: Duration::from_nanos(stats.cpu_usage.total_usage),
    };
    // A missing preread is the zero time, year 1, which parse_utc refuses.
    let precpu = parse_utc(&raw.preread)
        .zip(raw.precpu_stats.as_ref())
        .map(|(at, stats)| reading(at, stats));
    Ok(Stats {
        cpu: reading(at, &raw.cpu_stats),
        precpu,
        resident: Bytes(raw.memory_stats.usage.saturating_sub(inactive)),
        processes: raw.pids_stats.current,
    })
}

/// Percent of one core between two readings of a container's counters.
pub fn cpu_percent(before: CpuReading, after: CpuReading) -> f32 {
    let elapsed = after.at.saturating_sub(before.at);
    if elapsed.is_zero() {
        return 0.0;
    }
    (after.total.saturating_sub(before.total).as_secs_f64() / elapsed.as_secs_f64() * 100.0) as f32
}

/// Parses `GET /containers/{id}/json` into the time the container last started.
pub fn parse_started_at(body: &[u8]) -> anyhow::Result<UnixMillis> {
    #[derive(Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct Inspect {
        state: State,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct State {
        started_at: String,
    }
    let inspect: Inspect = serde_json::from_slice(body).context("parsing container inspect")?;
    parse_utc(&inspect.state.started_at)
        .map(|since_epoch| UnixMillis(since_epoch.as_millis() as u64))
        .with_context(|| format!("bad StartedAt {:?}", inspect.state.started_at))
}

/// Parses the engine's UTC timestamps, `2026-11-27T11:55:56.76605371Z`, into
/// the time since the Unix epoch. Times before the epoch are `None`.
fn parse_utc(text: &str) -> Option<Duration> {
    let (date, time) = text.strip_suffix('Z')?.split_once('T')?;
    let mut date = date.splitn(3, '-').map(str::parse::<i64>);
    let (year, month, day) = (date.next()?.ok()?, date.next()?.ok()?, date.next()?.ok()?);
    let (clock, fraction) = time.split_once('.').unwrap_or((time, "0"));
    let mut clock = clock.splitn(3, ':').map(str::parse::<i64>);
    let (hour, minute, second) = (
        clock.next()?.ok()?,
        clock.next()?.ok()?,
        clock.next()?.ok()?,
    );
    let nanos: u32 = format!("{fraction:0<9}").get(..9)?.parse().ok()?;
    // Days from 1970-01-01 to the civil date (Howard Hinnant's days_from_civil).
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let day_of_year = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    let days = era * 146_097 + day_of_era - 719_468;
    let seconds = days * 86_400 + hour * 3_600 + minute * 60 + second;
    Some(Duration::new(u64::try_from(seconds).ok()?, nanos))
}

/// Parses `GET /info` into the limits of the engine's VM.
pub fn parse_info(body: &[u8]) -> anyhow::Result<DockerVm> {
    #[derive(Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct Info {
        #[serde(rename = "NCPU")]
        ncpu: u32,
        mem_total: u64,
    }
    let info: Info = serde_json::from_slice(body).context("parsing /info")?;
    Ok(DockerVm {
        cpus: info.ncpu,
        memory: Bytes(info.mem_total),
    })
}

/// How long the engine may take.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// For one request, connect included.
    pub request: Duration,
    /// For one read: the info, the list, and every container's stats and inspect.
    pub pass: Duration,
    /// How long the reader leaves the engine alone after a read ran out of time.
    pub backoff: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            request: Duration::from_secs(1),
            pass: Duration::from_secs(3),
            backoff: Duration::from_secs(30),
        }
    }
}

/// One read of the engine.
#[derive(Clone, Debug, PartialEq)]
pub struct Reading {
    pub socket: PathBuf,
    pub vm: DockerVm,
    pub containers: Vec<Container>,
}

/// Reads the engine, keeping what it learned of each container between reads.
#[derive(Default)]
pub struct DockerReader {
    limits: Limits,
    kept: HashMap<ContainerId, Kept>,
    /// After a read that ran out of time, the next read waits until then.
    paused_until: Option<Instant>,
}

impl DockerReader {
    pub fn new(limits: Limits) -> Self {
        Self {
            limits,
            ..Self::default()
        }
    }

    /// The engine at the first candidate that accepts a connection: its VM
    /// limits and its running containers with their use. A read that runs out
    /// of time pauses reads for [`Limits::backoff`], so a frozen engine costs
    /// one bounded wait, not one on every tick.
    pub fn read(&mut self, candidates: &[PathBuf]) -> anyhow::Result<Reading> {
        let now = Instant::now();
        if let Some(until) = self.paused_until.filter(|until| now < *until) {
            bail!(
                "the engine did not answer in time; next try in {} s",
                (until - now).as_secs() + 1
            );
        }
        let end = now + self.limits.pass;
        let result = find_socket(candidates, end).and_then(|socket| self.pass(socket, end));
        self.paused_until = match &result {
            Err(error) if http::timed_out(error) => Some(Instant::now() + self.limits.backoff),
            _ => None,
        };
        result
    }

    fn pass(&mut self, socket: PathBuf, end: Instant) -> anyhow::Result<Reading> {
        let request = self.limits.request;
        let get = |path: &str| http::get(&socket, path, end.min(Instant::now() + request));
        let vm = parse_info(&get("/info")?)?;
        let mut containers = parse_containers(&get("/containers/json")?)?;
        let mut kept = HashMap::new();
        for container in &mut containers {
            let path = format!(
                "/containers/{}/stats?stream=false&one-shot=true",
                container.id.0
            );
            // A container that stopped between the list and its stats has no use to count.
            let stats = unless_timed_out(get(&path).and_then(|body| parse_stats(&body)))?;
            let last = self.kept.get(&container.id).copied().unwrap_or_default();
            // A CPU counter that went down belongs to a new run: the container restarted.
            let restarted = last
                .cpu
                .zip(stats)
                .is_some_and(|(before, stats)| stats.cpu.total < before.total);
            let started = match last.started {
                Some(start) if !restarted => Some(start),
                _ => unless_timed_out(
                    get(&format!("/containers/{}/json", container.id.0))
                        .and_then(|body| parse_started_at(&body)),
                )?,
            };
            if let Some(start) = started {
                container.started_at = start;
            }
            if let Some(stats) = stats {
                if let Some(before) = last.cpu.or(stats.precpu) {
                    container.cpu_percent = cpu_percent(before, stats.cpu);
                }
                container.resident = stats.resident;
                container.processes = stats.processes;
            }
            kept.insert(
                container.id.clone(),
                Kept {
                    cpu: stats.map(|stats| stats.cpu),
                    started,
                },
            );
        }
        self.kept = kept;
        Ok(Reading {
            socket,
            vm,
            containers,
        })
    }
}

/// What a reader keeps of a container from its last read. The start time
/// stays while the container stays in the list and its CPU counter does not
/// go down.
#[derive(Clone, Copy, Default)]
struct Kept {
    cpu: Option<CpuReading>,
    started: Option<UnixMillis>,
}

/// `None` for a failed request, unless it ran out of time: then the whole read fails.
fn unless_timed_out<T>(result: anyhow::Result<T>) -> anyhow::Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error) if http::timed_out(&error) => Err(error),
        Err(_) => Ok(None),
    }
}
