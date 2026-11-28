//! Docker over its Unix socket, against recorded engine responses. No real Docker.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};

use hogtop::model::{
    Bytes, ComposeProject, ContainerId, DockerVm, Label, Member, Owner, UnixMillis, Worktree,
};
use hogtop::observe::http::parse_response;
use hogtop::observe::{
    DockerReader, ProcessTable, attribute, cpu_percent, find_socket, parse_containers, parse_stats,
    socket_candidates,
};
use sha2::{Digest, Sha256};

const CONTAINERS_HTTP: &[u8] = include_bytes!("fixtures/docker/containers.http");
const CONTAINERS_JSON: &[u8] = include_bytes!("fixtures/docker/containers.json");
const INFO_HTTP: &[u8] = include_bytes!("fixtures/docker/info.http");
const STATS_JSON: &[u8] = include_bytes!("fixtures/docker/stats.json");

fn id(letter: char) -> ContainerId {
    ContainerId(letter.to_string().repeat(64))
}

#[test]
fn a_chunked_response_is_joined_into_its_body() {
    let response = parse_response(CONTAINERS_HTTP).unwrap();
    assert_eq!(response.status, 200);
    assert_eq!(response.body, CONTAINERS_JSON);
}

#[test]
fn a_content_length_response_ends_at_its_length() {
    let mut raw = INFO_HTTP.to_vec();
    raw.extend_from_slice(b"trailing bytes of nothing");
    let body = parse_response(&raw).unwrap().body;
    assert!(body.starts_with(b"{") && body.ends_with(b"}"));
}

#[test]
fn a_content_length_body_that_ends_early_is_an_error() {
    let raw = b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\n{\"a\":";
    assert!(parse_response(raw).is_err());
}

#[test]
fn a_truncated_chunked_response_is_an_error() {
    let cut = &CONTAINERS_HTTP[..CONTAINERS_HTTP.len() - 40];
    assert!(parse_response(cut).is_err());
}

#[test]
fn a_chunk_size_that_overflows_is_an_error_not_a_panic() {
    let raw =
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nffffffffffffffff\r\nab\r\n0\r\n\r\n";
    assert!(parse_response(raw).is_err());
}

#[test]
fn containers_carry_their_compose_project_and_working_dir() {
    let containers = parse_containers(CONTAINERS_JSON).unwrap();
    assert_eq!(containers.len(), 4);
    assert_eq!(containers[0].id, id('a'));
    assert_eq!(containers[0].project, Some(ComposeProject("demo".into())));
    assert_eq!(
        containers[0].working_dir,
        Some(PathBuf::from("/home/dev/work/app-a/infra"))
    );
    assert_eq!(containers[2].project, None);
    assert_eq!(containers[3].project, None);
}

#[test]
fn memory_leaves_out_the_inactive_page_cache() {
    let stats = parse_stats(STATS_JSON).unwrap();
    assert_eq!(stats.resident, Bytes(45_367_296 - 17_403_904));
    assert_eq!(stats.processes, 11);
}

#[test]
fn cpu_percent_is_cpu_time_over_wall_time() {
    use std::time::Duration;
    let percent = cpu_percent(
        Duration::from_millis(1_000),
        Duration::from_millis(1_500),
        Duration::from_millis(250),
    );
    assert_eq!(percent, 200.0);
    assert_eq!(
        cpu_percent(Duration::ZERO, Duration::ZERO, Duration::ZERO),
        0.0
    );
}

/// Serves recorded responses on a Unix socket, one request per connection.
fn fake_engine(folder: &Path) -> PathBuf {
    let socket = folder.join("docker.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut request_line = String::new();
            let mut reader = BufReader::new(&stream);
            reader.read_line(&mut request_line).unwrap();
            loop {
                let mut header = String::new();
                reader.read_line(&mut header).unwrap();
                if header == "\r\n" {
                    break;
                }
            }
            let path = request_line.split(' ').nth(1).unwrap().to_owned();
            let json = |body: &[u8]| {
                let mut response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
                    body.len()
                )
                .into_bytes();
                response.extend_from_slice(body);
                response
            };
            let response = if path == "/info" {
                INFO_HTTP.to_vec()
            } else if path == "/containers/json" {
                CONTAINERS_HTTP.to_vec()
            } else if path.contains("/stats?") {
                json(STATS_JSON)
            } else if path.starts_with(&format!("/containers/{}", id('a').0)) {
                json(br#"{"State":{"Status":"running","StartedAt":"2026-11-27T11:55:56.76605371Z"}}"#)
            } else if path.starts_with(&format!("/containers/{}", id('b').0)) {
                json(br#"{"State":{"Status":"running","StartedAt":"2026-11-27T11:50:00Z"}}"#)
            } else if path.starts_with("/containers/") {
                json(br#"{"State":{"Status":"running","StartedAt":"2026-11-28T09:00:00Z"}}"#)
            } else {
                b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n".to_vec()
            };
            stream.write_all(&response).unwrap();
        }
    });
    socket
}

#[test]
fn a_compose_project_is_one_workload_owned_by_its_working_dirs_worktree() {
    let folder = tempfile::tempdir().unwrap();
    let socket = fake_engine(folder.path());

    let (vm, containers) = DockerReader::default().read(&socket).unwrap();
    assert_eq!(
        vm,
        DockerVm {
            cpus: 8,
            memory: Bytes(8_326_709_248)
        }
    );

    let worktree = |path: &Path| {
        path.starts_with("/home/dev/work/app-a").then(|| Worktree {
            root: PathBuf::from("/home/dev/work/app-a"),
        })
    };
    let attribution = attribute(&ProcessTable::new([]), &containers, UnixMillis(0), worktree);

    assert_eq!(attribution.workloads.len(), 1);
    let demo = &attribution.workloads[0];
    assert_eq!(demo.label, Label::Compose(ComposeProject("demo".into())));
    assert_eq!(
        demo.owner,
        Owner {
            agent: None,
            worktree: worktree(Path::new("/home/dev/work/app-a"))
        }
    );
    // The project is up since its earliest container started, the second one
    // listed, not since it was created.
    assert_eq!(demo.since, UnixMillis(1_795_780_200_000));
    assert_eq!(
        demo.members,
        vec![Member::Container(id('a')), Member::Container(id('b'))]
    );
    assert_eq!(demo.sample.processes, 22);
    assert_eq!(demo.sample.resident, Bytes(2 * (45_367_296 - 17_403_904)));

    // Containers of no project are unowned, and each container is counted once.
    assert_eq!(
        attribution.unowned.members,
        vec![Member::Container(id('c')), Member::Container(id('d'))]
    );
}

#[test]
fn an_engine_that_is_not_there_is_an_error_not_a_panic() {
    let folder = tempfile::tempdir().unwrap();
    let missing = folder.path().join("docker.sock");
    assert!(DockerReader::default().read(&missing).is_err());
    let reason = find_socket(std::slice::from_ref(&missing)).unwrap_err();
    assert!(reason.contains(&missing.display().to_string()), "{reason}");
}

fn write_context(docker_config: &Path, name: &str, host: &str) {
    let digest: String = Sha256::digest(name.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let meta = docker_config.join("contexts/meta").join(digest);
    std::fs::create_dir_all(&meta).unwrap();
    std::fs::write(
        meta.join("meta.json"),
        format!(r#"{{"Name":"{name}","Endpoints":{{"docker":{{"Host":"{host}"}}}}}}"#),
    )
    .unwrap();
    std::fs::write(
        docker_config.join("config.json"),
        format!(r#"{{"auths":{{}},"currentContext":"{name}"}}"#),
    )
    .unwrap();
}

#[test]
fn the_socket_comes_from_docker_host_then_the_context_then_the_defaults() {
    let home = tempfile::tempdir().unwrap();
    let docker_config = home.path().join(".docker");
    write_context(&docker_config, "colima", "unix:///ctx/docker.sock");

    let candidates =
        socket_candidates(Some("unix:///env/docker.sock"), &docker_config, home.path());
    assert_eq!(
        candidates,
        vec![
            PathBuf::from("/env/docker.sock"),
            PathBuf::from("/ctx/docker.sock"),
            home.path().join(".orbstack/run/docker.sock"),
            home.path().join(".docker/run/docker.sock"),
            PathBuf::from("/var/run/docker.sock"),
        ]
    );
}

#[test]
fn endpoints_that_are_not_unix_sockets_are_skipped() {
    let home = tempfile::tempdir().unwrap();
    let docker_config = home.path().join(".docker");
    write_context(&docker_config, "remote", "ssh://builder");

    let candidates = socket_candidates(Some("tcp://10.0.0.2:2375"), &docker_config, home.path());
    assert_eq!(candidates[0], home.path().join(".orbstack/run/docker.sock"));
    assert_eq!(candidates.len(), 3);
}

#[test]
fn the_default_context_and_a_missing_config_fall_through_to_the_defaults() {
    let home = tempfile::tempdir().unwrap();
    let docker_config = home.path().join(".docker");
    assert_eq!(
        socket_candidates(None, &docker_config, home.path()).len(),
        3
    );

    std::fs::create_dir_all(&docker_config).unwrap();
    std::fs::write(
        docker_config.join("config.json"),
        r#"{"currentContext":"default"}"#,
    )
    .unwrap();
    assert_eq!(
        socket_candidates(None, &docker_config, home.path()).len(),
        3
    );
}

#[test]
fn the_first_candidate_that_exists_wins() {
    let folder = tempfile::tempdir().unwrap();
    let candidates: Vec<PathBuf> = ["one.sock", "two.sock", "three.sock"]
        .iter()
        .map(|name| folder.path().join(name))
        .collect();
    std::fs::write(&candidates[1], "").unwrap();
    std::fs::write(&candidates[2], "").unwrap();
    assert_eq!(find_socket(&candidates), Ok(candidates[1].clone()));
}
