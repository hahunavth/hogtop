use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use hogtop::model::{ComposeProject, DockerReach, Member, Snapshot, Workload, WorkloadKind};
#[cfg(target_os = "linux")]
use hogtop::model::{ContainerId, Pid};
use hogtop::observe;

const GATE: &str = "HOGTOP_DOCKER_TESTS";
const ATTEMPTS: usize = 40;
const PAUSE: Duration = Duration::from_millis(250);

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/compose-live")
}

fn worktree_root(folder: &Path) -> PathBuf {
    folder
        .ancestors()
        .find(|folder| folder.join(".git").exists())
        .expect("the fixture folder sits in a worktree")
        .to_path_buf()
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
            .current_dir(fixture())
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
        let _ = self.compose(&["down", "-v", "--remove-orphans"]).output();
    }
}

fn sole_workload<'a>(snapshot: &'a Snapshot, name: &ComposeProject) -> Option<&'a Workload> {
    let mut matching = snapshot.workloads.iter().filter(
        |workload| matches!(&workload.kind, WorkloadKind::Compose(project) if project == name),
    );
    let sole = matching.next()?;
    matching.next().is_none().then_some(sole)
}

fn ready(snapshot: &Snapshot, name: &ComposeProject) -> bool {
    matches!(snapshot.docker, DockerReach::Reached { .. })
        && sole_workload(snapshot, name).is_some_and(|workload| {
            workload.members.len() == 2
                && workload
                    .members
                    .iter()
                    .all(|member| matches!(member, Member::Container(_)))
                && workload.sample.cpu_percent > 0.0
        })
}

#[cfg(target_os = "linux")]
fn host_pids(id: &ContainerId) -> Vec<Pid> {
    let output = Command::new("docker")
        .args(["inspect", "-f", "{{.State.Pid}}"])
        .arg(&id.0)
        .output()
        .expect("docker inspect runs");
    assert!(
        output.status.success(),
        "docker inspect failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let init: u32 = String::from_utf8_lossy(&output.stdout)
        .trim()
        .parse()
        .expect("a container init pid");

    let mut pids = vec![Pid(init)];
    let mut next = 0;
    while let Some(&pid) = pids.get(next) {
        next += 1;
        let raw = pid.0;
        let Ok(children) = std::fs::read_to_string(format!("/proc/{raw}/task/{raw}/children"))
        else {
            continue;
        };
        for child in children
            .split_whitespace()
            .filter_map(|child| child.parse::<u32>().ok())
        {
            let child = Pid(child);
            if !pids.contains(&child) {
                pids.push(child);
            }
        }
    }
    pids
}

#[test]
fn a_real_compose_project_is_one_workload_owned_by_its_worktree() {
    let enabled = std::env::var(GATE).is_ok_and(|value| value == "1");
    if !enabled {
        eprintln!("set {GATE}=1 to run this test against a real Docker engine");
        return;
    }

    let project = Project::new();
    project.up();
    let name = ComposeProject(project.name.clone());

    let mut attempts = 0;
    let snapshot = loop {
        attempts += 1;
        std::thread::sleep(PAUSE);
        let snapshot = observe::sample().unwrap();
        if ready(&snapshot, &name) {
            break snapshot;
        }
        assert!(
            attempts < ATTEMPTS,
            "the project did not settle in {ATTEMPTS} samples:\n{snapshot:#?}"
        );
    };

    assert!(matches!(snapshot.docker, DockerReach::Reached { .. }));
    let workload = sole_workload(&snapshot, &name).expect("one workload for the project");
    assert_eq!(workload.members.len(), 2);
    assert!(
        workload
            .members
            .iter()
            .all(|member| matches!(member, Member::Container(_)))
    );
    let worktree = workload
        .owner
        .worktree
        .as_ref()
        .expect("the fixture folder is in a worktree");
    assert_eq!(worktree.root, worktree_root(&fixture()));
    assert!(workload.sample.cpu_percent > 0.0);
    assert!(workload.sample.resident.0 > 0);

    #[cfg(target_os = "linux")]
    {
        let mut pids = Vec::new();
        for member in &workload.members {
            if let Member::Container(id) = member {
                pids.extend(host_pids(id));
            }
        }
        assert!(pids.len() >= 2, "the containers hold {pids:?}");
        assert!(
            workload.sample.processes as usize >= pids.len(),
            "{} processes for {} host pids",
            workload.sample.processes,
            pids.len()
        );
        for pid in &pids {
            assert!(
                !snapshot.unowned.members.contains(&Member::Process(*pid)),
                "pid {} is in a container, so it is not unowned",
                pid.0
            );
        }
    }
}
