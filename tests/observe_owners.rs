//! Owner resolution and workload grouping on a recorded process table.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use hogtop::model::{
    AgentKind, Bytes, ComposeProject, ContainerId, Label, Member, Pid, SessionShare, UnixMillis,
    Workload, WorkloadKind, Worktree,
};
use hogtop::observe::{Attribution, Container, Proc, ProcessTable, attribute, heavy_label};

const AT: UnixMillis = UnixMillis(100_000);

fn processes() -> Vec<Proc> {
    serde_json::from_str(include_str!("fixtures/processes.json")).unwrap()
}

/// The fixture's repositories.
fn worktree_of(folder: &Path) -> Option<Worktree> {
    let roots = [
        "/home/dev/work/app-a",
        "/home/dev/work/app-b",
        "/home/dev/work/app-c",
    ];
    folder
        .ancestors()
        .find(|ancestor| roots.iter().any(|root| Path::new(root) == *ancestor))
        .map(|root| Worktree {
            root: root.to_path_buf(),
        })
}

fn attributed() -> Attribution {
    attribute(&ProcessTable::new(processes()), &[], AT, worktree_of)
}

fn pids(members: &[Member]) -> Vec<u32> {
    members
        .iter()
        .map(|member| match member {
            Member::Process(pid) => pid.0,
            Member::Container(id) => panic!("unexpected container {id:?}"),
        })
        .collect()
}

fn session(attribution: &Attribution, agent_pid: u32) -> &SessionShare {
    attribution
        .sessions
        .iter()
        .find(|share| share.session.pid == Pid(agent_pid))
        .unwrap_or_else(|| panic!("no session for pid {agent_pid}"))
}

fn workload<'a>(attribution: &'a Attribution, label: &str) -> &'a Workload {
    attribution
        .workloads
        .iter()
        .find(|workload| workload.label() == Label::Command(label.to_owned()))
        .unwrap_or_else(|| panic!("no {label} workload"))
}

fn worktree(root: &str) -> Option<Worktree> {
    Some(Worktree {
        root: PathBuf::from(root),
    })
}

#[test]
fn a_process_belongs_to_its_nearest_agent_ancestor() {
    let attribution = attributed();
    let claude = session(&attribution, 102);

    assert_eq!(claude.session.kind, AgentKind::Claude);
    assert_eq!(claude.session.started_at, UnixMillis(4_000));
    assert_eq!(claude.worktree, worktree("/home/dev/work/app-a"));
    // yes -> zsh -> claude: both below the agent, the agent itself, and the
    // bundled grep that runs as the claude executable under another name.
    assert_eq!(pids(&claude.members), vec![102, 103, 104, 105, 107]);
}

#[test]
fn a_bundled_tool_that_runs_as_the_agent_executable_is_no_session_of_its_own() {
    let attribution = attributed();
    assert!(
        attribution
            .sessions
            .iter()
            .all(|share| share.session.pid != Pid(105))
    );
}

#[test]
fn an_agent_run_by_an_interpreter_is_found_by_its_script() {
    let attribution = attributed();
    let codex = session(&attribution, 200);
    assert_eq!(codex.session.kind, AgentKind::Codex);
    // The shell and pnpm above vitest, and an editor on a vitest config file.
    assert_eq!(pids(&codex.members), vec![200, 201, 202, 214]);
}

#[test]
fn a_workload_is_the_tree_under_its_topmost_heavy_command() {
    let attribution = attributed();
    let vitest = workload(&attribution, "vitest");

    assert_eq!(vitest.owner.agent.as_ref().unwrap().pid, Pid(200));
    assert_eq!(vitest.owner.worktree, worktree("/home/dev/work/app-b"));
    assert_eq!(vitest.since, UnixMillis(9_000));
    // The root, its 9 workers (which match vitest too), and an esbuild child.
    assert_eq!(pids(&vitest.members), (203..=213).collect::<Vec<_>>());
    assert_eq!(vitest.sample.processes, 11);
    assert_eq!(vitest.sample.cpu_percent, 20.0 + 9.0 * 90.0 + 1.0);
    assert_eq!(vitest.sample.resident.0, (300 + 9 * 250 + 15) * 1024 * 1024);
    assert_eq!(vitest.sample.at, AT);
}

#[test]
fn an_agent_started_by_a_heavy_command_is_never_part_of_its_workload() {
    let attribution = attributed();
    // zsh -> cargo run -> codex -> zsh: the codex session keeps its own processes.
    assert_eq!(pids(&session(&attribution, 602).members), vec![602, 603]);
    let cargo_run = attribution
        .workloads
        .iter()
        .find(|workload| workload.members.contains(&Member::Process(Pid(601))))
        .unwrap();
    assert_eq!(pids(&cargo_run.members), vec![601]);
}

#[test]
fn a_persons_heavy_command_is_a_workload_with_no_agent() {
    let attribution = attributed();
    let cargo = workload(&attribution, "cargo");

    assert_eq!(cargo.owner.agent, None);
    assert_eq!(cargo.owner.worktree, worktree("/home/dev/work/app-a"));
    assert_eq!(pids(&cargo.members), vec![301, 302]);
    assert!(
        attribution
            .workloads
            .iter()
            .all(|workload| workload.label() != Label::Command("rustc".into()))
    );
}

#[test]
fn processes_with_no_agent_ancestor_and_no_workload_are_unowned() {
    let attribution = attributed();
    let unowned = &attribution.unowned;
    // launchd, the terminal app, login, three person shells, top, the
    // children of a reused pid, and a process whose parent is gone.
    assert_eq!(
        pids(&unowned.members),
        vec![1, 90, 100, 101, 199, 300, 303, 401, 402, 500, 600]
    );
}

#[test]
fn a_reused_pid_does_not_adopt_processes_older_than_itself() {
    let attribution = attributed();
    let new_claude = session(&attribution, 400);
    assert_eq!(new_claude.session.started_at, UnixMillis(50_000));
    assert_eq!(pids(&new_claude.members), vec![400, 403]);
}

#[test]
fn each_process_is_counted_once() {
    let processes = processes();
    let attribution = attributed();

    let mut seen: HashMap<u32, usize> = HashMap::new();
    let groups = attribution
        .workloads
        .iter()
        .map(|workload| (&workload.members, workload.sample))
        .chain(
            attribution
                .sessions
                .iter()
                .map(|share| (&share.members, share.sample)),
        )
        .chain([(&attribution.unowned.members, attribution.unowned.sample)]);
    let (mut cpu, mut resident, mut count) = (0.0_f32, 0_u64, 0_u32);
    for (members, sample) in groups {
        for pid in pids(members) {
            *seen.entry(pid).or_default() += 1;
        }
        cpu += sample.cpu_percent;
        resident += sample.resident.0;
        count += sample.processes;
    }

    assert_eq!(seen.len(), processes.len());
    assert!(seen.values().all(|times| *times == 1), "{seen:?}");
    assert_eq!(count as usize, processes.len());
    assert_eq!(
        resident,
        processes.iter().map(|p| p.resident.0).sum::<u64>()
    );
    let total_cpu: f32 = processes.iter().map(|p| p.cpu_percent).sum();
    assert!((cpu - total_cpu).abs() < 0.01, "{cpu} != {total_cpu}");
}

#[test]
fn workloads_come_heaviest_first() {
    let attribution = attributed();
    let labels: Vec<Label> = attribution.workloads.iter().map(Workload::label).collect();
    assert_eq!(
        labels,
        [
            Label::Command("vitest".into()),
            Label::Command("cargo".into()),
            Label::Command("docker compose".into()),
            Label::Command("cargo".into()),
        ]
    );
}

fn proc(argv: &[&str]) -> Proc {
    Proc {
        pid: Pid(1),
        parent: None,
        name: argv[0].rsplit('/').next().unwrap().to_owned(),
        argv: argv.iter().map(|arg| (*arg).to_owned()).collect(),
        cwd: None,
        started_at: UnixMillis(0),
        cpu_percent: 0.0,
        resident: hogtop::model::Bytes(0),
    }
}

#[test]
fn heavy_commands_match_on_executable_and_arguments() {
    let cases: &[(&[&str], Option<&str>)] = &[
        (
            &["node", "/r/node_modules/vitest/vitest.mjs", "run"],
            Some("vitest"),
        ),
        (
            &["node", "/r/node_modules/typescript/bin/tsc", "-b"],
            Some("tsc"),
        ),
        (
            &["node", "/r/node_modules/typescript/lib/tsserver.js"],
            None,
        ),
        (
            &["node", "/r/node_modules/@playwright/test/cli.js", "test"],
            Some("playwright"),
        ),
        (&["python3", "-m", "pytest", "-x"], Some("pytest")),
        (&["/usr/bin/go", "test", "./..."], Some("go")),
        (&["go", "version"], None),
        (&["docker", "compose", "up"], Some("docker compose")),
        (&["docker", "ps"], None),
        (
            &[
                "java",
                "-cp",
                "x.jar",
                "org.gradle.launcher.daemon.bootstrap.GradleDaemon",
            ],
            Some("gradle"),
        ),
        (
            &["/cache/chrome-headless-shell", "--headless=new"],
            Some("chromium"),
        ),
        (&["vim", "vitest.config.ts"], None),
        (&["node", "/r/scripts/vitest.mjs", "run"], Some("vitest")),
        (&["python3", "/r/tools/pytest.py", "-x"], Some("pytest")),
        (
            &[
                "node",
                "/r/scripts/build.mjs",
                "--config",
                "vitest.config.ts",
            ],
            None,
        ),
        (&["cat", "/r/node_modules/vitest/package.json"], None),
    ];
    for (argv, label) in cases {
        assert_eq!(heavy_label(&proc(argv)), *label, "{argv:?}");
    }
}

/// A process of a recorded Linux machine, 10% of a core and 10 MiB each.
fn linux(pid: u32, parent: u32, argv: &[&str]) -> Proc {
    Proc {
        pid: Pid(pid),
        parent: Some(Pid(parent)),
        name: argv[0]
            .rsplit('/')
            .next()
            .unwrap()
            .chars()
            .take(15)
            .collect(),
        argv: argv.iter().map(|arg| (*arg).to_owned()).collect(),
        cwd: Some(PathBuf::from("/home/dev/work/app-a")),
        started_at: UnixMillis(u64::from(pid)),
        cpu_percent: 10.0,
        resident: Bytes(10 << 20),
    }
}

fn container(letter: char, project: Option<&str>, cpu_percent: f32) -> Container {
    Container {
        id: ContainerId(letter.to_string().repeat(64)),
        project: project.map(|name| ComposeProject(name.to_owned())),
        working_dir: Some(PathBuf::from("/home/dev/work/app-a/infra")),
        started_at: UnixMillis(0),
        cpu_percent,
        resident: Bytes(100 << 20),
        processes: 2,
    }
}

#[test]
fn a_process_inside_a_container_is_counted_once_by_the_container() {
    let [a, b, c, e] = ['a', 'b', 'c', 'e'].map(|letter| letter.to_string().repeat(64));
    let shim = |pid, id: &str| {
        linux(
            pid,
            10,
            &[
                "/usr/bin/containerd-shim-runc-v2",
                "-namespace",
                "moby",
                "-id",
                id,
                "-address",
                "/run/containerd/containerd.sock",
            ],
        )
    };
    // Native Docker on Linux: each container's processes run on the host
    // below its runtime shim. A Podman container that this engine does not
    // list stays with the processes.
    let processes = vec![
        linux(2, 1, &["/sbin/init"]),
        linux(10, 2, &["/usr/bin/containerd"]),
        shim(20, &a),
        linux(21, 20, &["postgres"]),
        linux(22, 21, &["postgres: checkpointer"]),
        shim(30, &b),
        linux(31, 30, &["redis-server", "*:6379"]),
        shim(40, &c),
        linux(
            41,
            40,
            &["node", "/app/node_modules/vitest/vitest.mjs", "run"],
        ),
        linux(
            42,
            41,
            &["node", "/app/node_modules/vitest/dist/workers/forks.js"],
        ),
        linux(50, 2, &["/usr/bin/conmon", "--api-version", "1", "-c", &e]),
        linux(51, 50, &["sleep", "infinity"]),
        linux(60, 2, &["sshd"]),
        linux(61, 60, &["-bash"]),
        linux(62, 61, &["claude"]),
        linux(63, 62, &["docker", "compose", "up", "-d"]),
    ];
    let containers = [
        container('a', Some("demo"), 5.0),
        container('b', Some("demo"), 1.0),
        container('c', None, 180.0),
    ];
    let attribution = attribute(
        &ProcessTable::new(processes.clone()),
        &containers,
        AT,
        worktree_of,
    );

    let groups: Vec<&[Member]> = attribution
        .workloads
        .iter()
        .map(|workload| workload.members.as_slice())
        .chain(
            attribution
                .sessions
                .iter()
                .map(|share| share.members.as_slice()),
        )
        .chain([attribution.unowned.members.as_slice()])
        .collect();
    let mut members: Vec<&Member> = groups.iter().flat_map(|group| group.iter()).collect();
    members.sort();
    let inside = [21, 22, 31, 41, 42];
    let mut expected: Vec<Member> = processes
        .iter()
        .filter(|process| !inside.contains(&process.pid.0))
        .map(|process| Member::Process(process.pid))
        .chain(
            containers
                .iter()
                .map(|container| Member::Container(container.id.clone())),
        )
        .collect();
    expected.sort();
    assert_eq!(members, expected.iter().collect::<Vec<_>>());

    // The vitest run inside container c is that container's use, not a workload.
    let labels: Vec<Label> = attribution.workloads.iter().map(Workload::label).collect();
    assert_eq!(
        labels,
        [
            Label::Command("docker compose".into()),
            Label::Compose(ComposeProject("demo".into())),
        ]
    );

    let cpu: f32 = attribution
        .workloads
        .iter()
        .map(|workload| workload.sample.cpu_percent)
        .chain(
            attribution
                .sessions
                .iter()
                .map(|share| share.sample.cpu_percent),
        )
        .chain([attribution.unowned.sample.cpu_percent])
        .sum();
    let host = 10.0 * (processes.len() - inside.len()) as f32;
    assert_eq!(cpu, host + 5.0 + 1.0 + 180.0);
}

#[test]
fn a_heavy_command_names_the_hogtop_call_it_runs_under() {
    let processes = vec![
        linux(2, 1, &["/sbin/init"]),
        linux(10, 2, &["claude"]),
        linux(11, 10, &["/bin/zsh", "-c", "hogtop --cost 2 -- pnpm test"]),
        linux(12, 11, &["hogtop", "--cost", "2", "--", "pnpm", "test"]),
        linux(
            13,
            12,
            &["node", "/r/node_modules/pnpm/bin/pnpm.cjs", "test"],
        ),
        linux(
            14,
            13,
            &["node", "/r/node_modules/vitest/vitest.mjs", "run"],
        ),
        // Nested: the inner call runs inside the outer call's slot.
        linux(
            20,
            10,
            &["/usr/local/bin/hogtop", "--", "pnpm", "-r", "test"],
        ),
        linux(
            21,
            20,
            &["node", "/r/node_modules/pnpm/bin/pnpm.cjs", "-r", "test"],
        ),
        linux(22, 21, &["hogtop", "--", "cargo", "test"]),
        linux(23, 22, &["cargo", "test"]),
        // Skipped the queue: no wrapper, or one above the agent.
        linux(30, 10, &["cargo", "build"]),
        linux(40, 2, &["hogtop", "--", "sh", "-c", "codex"]),
        linux(41, 40, &["node", "/usr/local/bin/codex"]),
        linux(42, 41, &["go", "test", "./..."]),
        // hogtop run as a script is never a heavy command; the view is no wrapper.
        linux(
            50,
            10,
            &["node", "/r/node_modules/.bin/hogtop", "--", "vitest", "run"],
        ),
        linux(51, 50, &["hogtop", "--", "vitest", "run"]),
        linux(
            52,
            51,
            &["node", "/r/node_modules/vitest/vitest.mjs", "run"],
        ),
        linux(60, 10, &["hogtop", "--once"]),
        linux(61, 60, &["/usr/bin/go", "build"]),
    ];
    let attribution = attribute(&ProcessTable::new(processes), &[], AT, worktree_of);

    let via = |root: u32| {
        let workload = attribution
            .workloads
            .iter()
            .find(|workload| workload.members.first() == Some(&Member::Process(Pid(root))))
            .unwrap_or_else(|| panic!("no workload rooted at {root}"));
        match &workload.kind {
            WorkloadKind::Command { via, .. } => via.map(|pid| pid.0),
            WorkloadKind::Compose(project) => panic!("compose {project:?}"),
        }
    };
    assert_eq!(via(14), Some(12));
    assert_eq!(via(23), Some(20));
    assert_eq!(via(30), None);
    assert_eq!(via(42), None);
    assert_eq!(via(52), Some(51));
    assert_eq!(via(61), None);
    assert_eq!(attribution.workloads.len(), 6);
    let agent_share = &session(&attribution, 10).members;
    for wrapper in [12, 20, 22, 50, 51, 60] {
        assert!(agent_share.contains(&Member::Process(Pid(wrapper))));
    }
}
