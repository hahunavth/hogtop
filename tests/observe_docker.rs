//! Docker over its Unix socket, against recorded engine responses. No real Docker.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use hogtop::model::{
    Bytes, ComposeProject, ContainerId, DockerVm, Label, Member, Owner, UnixMillis, Worktree,
};
use hogtop::observe::http::{self, parse_response};
use hogtop::observe::{
    CpuReading, DockerReader, Limits, ProcessTable, attribute, cpu_percent, find_socket,
    parse_containers, parse_stats, socket_candidates,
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
fn cpu_percent_is_cpu_time_over_the_engines_read_times() {
    let reading = |at_ms, total_ms| CpuReading {
        at: Duration::from_millis(at_ms),
        total: Duration::from_millis(total_ms),
    };
    assert_eq!(cpu_percent(reading(0, 1_000), reading(250, 1_500)), 200.0);
    assert_eq!(cpu_percent(reading(0, 0), reading(0, 0)), 0.0);
}

/// Answers each GET on a Unix socket with what `respond` returns for its
/// path, one request per connection.
fn engine(folder: &Path, respond: impl Fn(&str) -> Vec<u8> + Send + 'static) -> PathBuf {
    let socket = folder.join("docker.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut request_line = String::new();
            let mut reader = BufReader::new(&stream);
            // A socket probe connects and closes without a request.
            if reader.read_line(&mut request_line).unwrap_or(0) == 0 {
                continue;
            }
            loop {
                let mut header = String::new();
                reader.read_line(&mut header).unwrap();
                if header == "\r\n" {
                    break;
                }
            }
            let path = request_line.split(' ').nth(1).unwrap();
            let _ = stream.write_all(&respond(path));
        }
    });
    socket
}

fn json(body: &[u8]) -> Vec<u8> {
    let mut response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
        body.len()
    )
    .into_bytes();
    response.extend_from_slice(body);
    response
}

/// Serves the recorded responses.
fn fake_engine(folder: &Path) -> PathBuf {
    engine(folder, |path| {
        if path == "/info" {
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
        }
    })
}

/// A list with one running container of the `demo` project.
fn one_container() -> Vec<u8> {
    json(
        format!(
            r#"[{{"Id":"{}","Created":1795700000,"Labels":{{"com.docker.compose.project":"demo"}}}}]"#,
            id('a').0
        )
        .as_bytes(),
    )
}

/// A one-shot stats body: `cpu_ns` of CPU time at `read`, and no preread.
fn stats(read: &str, cpu_ns: u64) -> Vec<u8> {
    json(
        format!(
            r#"{{"read":"{read}","preread":"0001-01-01T00:00:00Z","cpu_stats":{{"cpu_usage":{{"total_usage":{cpu_ns}}}}},"precpu_stats":{{"cpu_usage":{{"total_usage":0}}}},"memory_stats":{{"usage":1000}},"pids_stats":{{"current":1}}}}"#
        )
        .as_bytes(),
    )
}

#[test]
fn container_cpu_is_the_cpu_time_between_two_reads_over_their_read_times() {
    let folder = tempfile::tempdir().unwrap();
    let reads = Arc::new(AtomicUsize::new(0));
    let socket = engine(folder.path(), {
        let reads = Arc::clone(&reads);
        move |path| {
            if path == "/info" {
                INFO_HTTP.to_vec()
            } else if path == "/containers/json" {
                one_container()
            } else if path.contains("/stats?") {
                // 250 ms of CPU time over 500 ms between the engine's reads.
                match reads.fetch_add(1, Ordering::SeqCst) {
                    0 => stats("2026-11-28T09:00:00Z", 10_000_000_000),
                    _ => stats("2026-11-28T09:00:00.5Z", 10_250_000_000),
                }
            } else {
                json(br#"{"State":{"StartedAt":"2026-11-28T08:00:00Z"}}"#)
            }
        }
    });

    let mut reader = DockerReader::default();
    let socket = [socket];
    let first = reader.read(&socket).unwrap().containers;
    assert_eq!(first[0].cpu_percent, 0.0);
    let second = reader.read(&socket).unwrap().containers;
    assert_eq!(second[0].cpu_percent, 50.0);
}

#[test]
fn a_restarted_container_gets_its_new_start_time() {
    let folder = tempfile::tempdir().unwrap();
    let reads = Arc::new(AtomicUsize::new(0));
    let socket = engine(folder.path(), {
        let reads = Arc::clone(&reads);
        move |path| {
            let restarted = reads.load(Ordering::SeqCst) > 1;
            if path == "/info" {
                INFO_HTTP.to_vec()
            } else if path == "/containers/json" {
                one_container()
            } else if path.contains("/stats?") {
                // `docker restart` between the second and third read resets the CPU counter.
                match reads.fetch_add(1, Ordering::SeqCst) {
                    0 => stats("2026-11-28T09:00:00Z", 10_000_000_000),
                    1 => stats("2026-11-28T09:00:01Z", 11_000_000_000),
                    _ => stats("2026-11-28T09:00:02Z", 200_000_000),
                }
            } else if restarted {
                json(br#"{"State":{"StartedAt":"2026-11-28T09:00:01.8Z"}}"#)
            } else {
                json(br#"{"State":{"StartedAt":"2026-11-28T08:00:00Z"}}"#)
            }
        }
    });

    let mut reader = DockerReader::default();
    let socket = [socket];
    reader.read(&socket).unwrap();
    let before = reader.read(&socket).unwrap().containers;
    assert_eq!(before[0].started_at, UnixMillis(1_795_852_800_000));
    let after = reader.read(&socket).unwrap().containers;
    assert_eq!(after[0].started_at, UnixMillis(1_795_856_401_800));
}

#[test]
fn the_engines_own_previous_reading_counts_on_the_first_read() {
    let body = br#"{"read":"2026-11-28T09:00:01Z","preread":"2026-11-28T09:00:00Z","cpu_stats":{"cpu_usage":{"total_usage":3000000000}},"precpu_stats":{"cpu_usage":{"total_usage":2000000000}},"memory_stats":{"usage":0}}"#;
    let stats = parse_stats(body).unwrap();
    assert_eq!(cpu_percent(stats.precpu.unwrap(), stats.cpu), 100.0);
    assert_eq!(parse_stats(STATS_JSON).unwrap().precpu, None);
}

#[test]
fn a_compose_project_is_one_workload_owned_by_its_working_dirs_worktree() {
    let folder = tempfile::tempdir().unwrap();
    let socket = fake_engine(folder.path());

    let reading = DockerReader::default().read(&[socket]).unwrap();
    let containers = reading.containers;
    assert_eq!(
        reading.vm,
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
    assert_eq!(demo.label(), Label::Compose(ComposeProject("demo".into())));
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
    let reason = DockerReader::default()
        .read(std::slice::from_ref(&missing))
        .unwrap_err();
    assert!(
        format!("{reason:#}").contains(&missing.display().to_string()),
        "{reason:#}"
    );
}

/// Writes a context, and makes it `currentContext` in `config.json`.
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

    let candidates = socket_candidates(
        Some("unix:///env/docker.sock"),
        None,
        &docker_config,
        home.path(),
    );
    assert_eq!(
        candidates,
        vec![
            PathBuf::from("/env/docker.sock"),
            PathBuf::from("/ctx/docker.sock"),
            PathBuf::from("/var/run/docker.sock"),
            home.path().join(".orbstack/run/docker.sock"),
            home.path().join(".docker/run/docker.sock"),
        ]
    );
}

#[test]
fn docker_context_names_the_context_before_the_config_does() {
    let home = tempfile::tempdir().unwrap();
    let docker_config = home.path().join(".docker");
    write_context(&docker_config, "lima", "unix:///lima/docker.sock");
    write_context(&docker_config, "colima", "unix:///colima/docker.sock");

    let first = |context| socket_candidates(None, context, &docker_config, home.path())[0].clone();
    assert_eq!(first(Some("lima")), PathBuf::from("/lima/docker.sock"));
    assert_eq!(first(None), PathBuf::from("/colima/docker.sock"));
    assert_eq!(
        first(Some("default")),
        PathBuf::from("/var/run/docker.sock")
    );
}

#[test]
fn endpoints_that_are_not_unix_sockets_are_skipped() {
    let home = tempfile::tempdir().unwrap();
    let docker_config = home.path().join(".docker");
    write_context(&docker_config, "remote", "ssh://builder");

    let candidates = socket_candidates(
        Some("tcp://10.0.0.2:2375"),
        None,
        &docker_config,
        home.path(),
    );
    assert_eq!(candidates[0], PathBuf::from("/var/run/docker.sock"));
    assert_eq!(candidates.len(), 3);
}

#[test]
fn the_default_context_and_a_missing_config_fall_through_to_the_defaults() {
    let home = tempfile::tempdir().unwrap();
    let docker_config = home.path().join(".docker");
    assert_eq!(
        socket_candidates(None, None, &docker_config, home.path()).len(),
        3
    );

    std::fs::create_dir_all(&docker_config).unwrap();
    std::fs::write(
        docker_config.join("config.json"),
        r#"{"currentContext":"default"}"#,
    )
    .unwrap();
    assert_eq!(
        socket_candidates(None, None, &docker_config, home.path()).len(),
        3
    );
}

#[test]
fn the_first_candidate_that_accepts_a_connection_wins() {
    let folder = tempfile::tempdir().unwrap();
    let missing = folder.path().join("missing.sock");
    // The socket file of an engine that stopped: it exists and refuses connections.
    let stale = folder.path().join("stale.sock");
    drop(UnixListener::bind(&stale).unwrap());
    let live = fake_engine(folder.path());
    let later = folder.path().join("later.sock");
    let _later = UnixListener::bind(&later).unwrap();

    let candidates = [missing, stale, live.clone(), later];
    let deadline = Instant::now() + Duration::from_secs(5);
    assert_eq!(find_socket(&candidates, deadline).unwrap(), live);
    assert_eq!(
        DockerReader::default().read(&candidates).unwrap().socket,
        live
    );
}

/// Reads each request, then answers with `response` one byte at a time,
/// 20 ms apart: a whole, valid answer that takes seconds to arrive.
fn trickling_engine(folder: &Path, response: &'static [u8]) -> PathBuf {
    let socket = folder.join("slow.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            std::thread::spawn(move || {
                let mut request_line = String::new();
                BufReader::new(&stream)
                    .read_line(&mut request_line)
                    .unwrap();
                for byte in response {
                    if stream.write_all(&[*byte]).is_err() {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
            });
        }
    });
    socket
}

#[test]
fn a_request_ends_at_its_deadline_however_the_bytes_trickle() {
    let folder = tempfile::tempdir().unwrap();
    let socket = trickling_engine(folder.path(), INFO_HTTP);

    let error = http::get(
        &socket,
        "/info",
        Instant::now() + Duration::from_millis(200),
    )
    .unwrap_err();
    assert!(http::timed_out(&error), "{error:#}");
}

/// Accepts connections and reads their request line, then never answers.
/// Sends each request's path, so a test can see what reached the engine.
fn frozen_engine(folder: &Path) -> (PathBuf, mpsc::Receiver<String>) {
    let socket = folder.join("frozen.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let (sender, paths) = mpsc::channel();
    std::thread::spawn(move || {
        let mut open = Vec::new();
        for stream in listener.incoming() {
            let stream = stream.unwrap();
            let mut request_line = String::new();
            if BufReader::new(&stream)
                .read_line(&mut request_line)
                .unwrap_or(0)
                == 0
            {
                continue;
            }
            let path = request_line.split(' ').nth(1).unwrap_or_default();
            sender.send(path.to_owned()).unwrap();
            open.push(stream);
        }
    });
    (socket, paths)
}

#[test]
fn a_frozen_engine_costs_one_read_then_the_reader_backs_off() {
    let folder = tempfile::tempdir().unwrap();
    let (socket, paths) = frozen_engine(folder.path());
    let mut reader = DockerReader::new(Limits {
        request: Duration::from_millis(100),
        pass: Duration::from_millis(300),
        backoff: Duration::from_secs(3_600),
    });

    assert!(reader.read(std::slice::from_ref(&socket)).is_err());
    let paused = reader.read(std::slice::from_ref(&socket)).unwrap_err();
    assert!(format!("{paused:#}").contains("next try in"), "{paused:#}");

    // The engine handles connections in order, so once it reports this
    // marker it has reported every request the reader sent.
    let mut marker = std::os::unix::net::UnixStream::connect(&socket).unwrap();
    marker.write_all(b"GET /marker HTTP/1.1\r\n\r\n").unwrap();
    let reached: Vec<String> = paths.iter().take_while(|path| path != "/marker").collect();
    assert_eq!(reached, ["/info"]);
}

#[test]
fn a_read_ends_when_its_budget_is_spent_though_each_request_is_in_time() {
    let folder = tempfile::tempdir().unwrap();
    let socket = engine(folder.path(), |path| {
        if path == "/info" {
            INFO_HTTP.to_vec()
        } else if path == "/containers/json" {
            CONTAINERS_HTTP.to_vec()
        } else if path.contains("/stats?") {
            std::thread::sleep(Duration::from_millis(150));
            json(STATS_JSON)
        } else {
            json(br#"{"State":{"StartedAt":"2026-11-28T08:00:00Z"}}"#)
        }
    });
    // Four containers at 150 ms each fit the request limit, not the budget.
    let mut reader = DockerReader::new(Limits {
        request: Duration::from_secs(1),
        pass: Duration::from_millis(300),
        backoff: Duration::from_secs(3_600),
    });

    let error = reader.read(&[socket]).unwrap_err();
    assert!(http::timed_out(&error), "{error:#}");
}
