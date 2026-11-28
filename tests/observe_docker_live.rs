use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

#[cfg(target_os = "linux")]
use hogtop::model::Pid;
use hogtop::model::{ComposeProject, DockerReach, Member, Snapshot, WorkloadKind};
use hogtop::observe;

const ATTEMPTS: usize = 40;

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/compose-live")
}

struct Project {
    name: String,
    file: PathBuf,
}

impl Project {
    fn new() -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        Self {
            name: format!("hogtop-live-{}-{nanos}", std::process::id()),
            file: fixture().join("compose.yaml"),
        }
    }

    fn compose(&self, args: &[&str]) -> Command {
        let mut command = Command::new("docker");
        command
            .args(["compose", "-p"])
            .arg(&self.name)
            .arg("-f")
            .arg(&self.file)
            .args(args);
        command
    }

    fn up(&self) {
        let output = self
            .compose(&["up", "-d", "--quiet-pull"])
            .output()
            .expect("docker compose up runs");
        assert!(
            output.status.success(),
            "docker compose up failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = self
            .compose(&["down", "-t", "0", "-v", "--remove-orphans"])
            .output();
    }
}

fn settled(snapshot: &Snapshot, name: &ComposeProject) -> Option<usize> {
    if !matches!(snapshot.docker, DockerReach::Reached { .. }) {
        return None;
    }
    let mut matching = snapshot.workloads.iter().enumerate().filter(
        |(_, workload)| matches!(&workload.kind, WorkloadKind::Compose(project) if project == name),
    );
    let (slot, workload) = matching.next()?;
    if matching.next().is_some() {
        return None;
    }
    let ready = workload.members.len() == 2
        && workload
            .members
            .iter()
            .all(|member| matches!(member, Member::Container(_)))
        && workload.sample.cpu_percent > 0.0;
    ready.then_some(slot)
}

#[cfg(target_os = "linux")]
fn container_pids(project: &Project) -> Vec<u32> {
    let output = project
        .compose(&["top"])
        .output()
        .expect("docker compose top runs");
    assert!(
        output.status.success(),
        "docker compose top failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut lines = stdout.lines();
    let column = lines
        .next()
        .and_then(|header| header.split_whitespace().position(|title| title == "PID"))
        .expect("the top output names the PID column");
    lines
        .filter_map(|line| line.split_whitespace().nth(column))
        .filter_map(|pid| pid.parse().ok())
        .collect()
}

#[test]
#[ignore = "needs a Docker engine"]
fn a_real_compose_project_is_one_workload_owned_by_its_worktree() {
    let project = Project::new();
    project.up();
    let name = ComposeProject(project.name.clone());

    let mut attempts = 0;
    let (snapshot, slot) = loop {
        attempts += 1;
        let snapshot = observe::sample().unwrap();
        if let Some(slot) = settled(&snapshot, &name) {
            break (snapshot, slot);
        }
        assert!(
            attempts < ATTEMPTS,
            "the project did not settle in {ATTEMPTS} samples:\n{snapshot:#?}"
        );
    };

    let workload = &snapshot.workloads[slot];
    assert!(
        workload.sample.processes >= 2,
        "{} processes for two containers",
        workload.sample.processes
    );
    assert!(workload.sample.cpu_percent > 0.0);
    assert!(workload.sample.resident.0 > 0);
    let worktree = workload
        .owner
        .worktree
        .as_ref()
        .expect("the fixture folder is in a worktree");
    assert_eq!(worktree.root, Path::new(env!("CARGO_MANIFEST_DIR")));

    #[cfg(target_os = "linux")]
    {
        let pids = container_pids(&project);
        assert!(pids.len() >= 2, "the containers hold {pids:?}");
        for &pid in &pids {
            let pid = Pid(pid);
            let held = snapshot
                .workloads
                .iter()
                .any(|workload| workload.members.contains(&Member::Process(pid)))
                || snapshot
                    .sessions
                    .iter()
                    .any(|session| session.members.contains(&Member::Process(pid)))
                || snapshot.unowned.members.contains(&Member::Process(pid));
            assert!(
                !held,
                "pid {pid:?} is in a container, so no other group holds it"
            );
        }
    }
}
