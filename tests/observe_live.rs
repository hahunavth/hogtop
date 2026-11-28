use std::time::Instant;

use hogtop::model::{Owner, Pid, WorkloadKind};
use hogtop::observe::{self, Processes};

fn owner(owner: &Owner) -> String {
    let agent = owner.agent.as_ref().map_or("-".to_owned(), |agent| {
        format!("{:?} pid {}", agent.kind, agent.pid.0)
    });
    let worktree = owner.worktree.as_ref().map_or("-".to_owned(), |worktree| {
        worktree.root.display().to_string()
    });
    format!("{agent} @ {worktree}")
}

fn mib(bytes: u64) -> u64 {
    bytes / (1024 * 1024)
}

#[test]
#[ignore = "reads the real machine"]
fn prints_a_real_snapshot() {
    let started = Instant::now();
    let snapshot = observe::sample().unwrap();
    let took = started.elapsed();
    let machine = &snapshot.machine;
    println!("sample took {took:?}");
    println!(
        "cores {}P+{}E, memory {}/{} MiB, swap {}/{} MiB",
        machine.cores.performance,
        machine.cores.efficiency,
        mib(machine.memory.used.0),
        mib(machine.memory.total.0),
        mib(machine.swap.used.0),
        mib(machine.swap.total.0),
    );
    println!("docker {:?}", snapshot.docker);
    println!("\nworkloads");
    for workload in &snapshot.workloads {
        let label = match &workload.kind {
            WorkloadKind::Command { label, via: None } => format!("{label} (skipped queue)"),
            WorkloadKind::Command {
                label,
                via: Some(wrapper),
            } => format!("{label} via {}", wrapper.0),
            WorkloadKind::Compose(project) => format!("compose:{}", project.0),
        };
        let age_h = (snapshot.at.0 - workload.since.0) / 3_600_000;
        println!(
            "  {label:<28} cpu {:>6.1}% rss {:>6} MiB procs {:>3} up {age_h} h  {}",
            workload.sample.cpu_percent,
            mib(workload.sample.resident.0),
            workload.sample.processes,
            owner(&workload.owner)
        );
    }
    println!("\nagent sessions (processes outside workloads)");
    for share in &snapshot.sessions {
        println!(
            "  cpu {:>6.1}% rss {:>6} MiB procs {:>3}  {}",
            share.sample.cpu_percent,
            mib(share.sample.resident.0),
            share.sample.processes,
            owner(&Owner {
                agent: Some(share.session.clone()),
                worktree: share.worktree.clone(),
            })
        );
    }
    let unowned = &snapshot.unowned.sample;
    println!(
        "\nunowned cpu {:.1}% rss {} MiB procs {} members {}",
        unowned.cpu_percent,
        mib(unowned.resident.0),
        unowned.processes,
        snapshot.unowned.members.len()
    );
    let started = Instant::now();
    let me = observe::current_owner();
    println!(
        "\ncurrent_owner took {:?}: {}",
        started.elapsed(),
        owner(&me)
    );
}

#[test]
fn an_exited_pid_leaves_the_details_table() {
    let mut child = std::process::Command::new("sleep")
        .arg("30")
        .spawn()
        .expect("the child starts");
    let pid = Pid(child.id());
    let mut processes = Processes::new();
    assert_eq!(processes.of(&[pid]).len(), 1);
    child.kill().expect("the child is killed");
    child.wait().expect("the child is reaped");
    assert!(processes.of(&[pid]).is_empty());
}
