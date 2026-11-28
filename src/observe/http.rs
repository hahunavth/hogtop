//! A minimal HTTP/1.1 client for the Docker Engine's Unix socket: one GET per
//! connection, `Connection: close`, so the response ends at end of stream.

use std::io::{ErrorKind, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use anyhow::{Context, bail, ensure};

/// The longest a connect may take, within the request's deadline.
const CONNECT_TIMEOUT: Duration = Duration::from_millis(250);

/// The engine did not answer by the deadline.
#[derive(Debug)]
pub struct TimedOut;

impl std::fmt::Display for TimedOut {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("no answer in time")
    }
}

impl std::error::Error for TimedOut {}

/// Whether the error, or one of its causes, is [`TimedOut`].
pub fn timed_out(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| cause.is::<TimedOut>())
}

/// GETs `path` and returns the body of a 2xx response. The whole request,
/// connect included, ends by `deadline`, however slowly the bytes come.
pub fn get(socket: &Path, path: &str, deadline: Instant) -> anyhow::Result<Vec<u8>> {
    let mut stream = connect(socket, deadline)?;
    stream.set_write_timeout(Some(left(deadline)?))?;
    write!(
        stream,
        "GET {path} HTTP/1.1\r\nHost: docker\r\nConnection: close\r\n\r\n"
    )?;
    let mut raw = Vec::new();
    let mut buffer = [0; 16 * 1024];
    loop {
        // macOS refuses the option once the engine has closed its end; the
        // read then cannot block, so it goes ahead without it.
        let _ = stream.set_read_timeout(Some(left(deadline)?));
        match stream.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => raw.extend_from_slice(&buffer[..read]),
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(error) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                return Err(TimedOut).with_context(|| format!("reading GET {path}"));
            }
            Err(error) => return Err(error).with_context(|| format!("reading GET {path}")),
        }
    }
    let response = parse_response(&raw).with_context(|| format!("GET {path}"))?;
    ensure!(
        (200..300).contains(&response.status),
        "GET {path} answered {}: {}",
        response.status,
        String::from_utf8_lossy(&response.body).trim()
    );
    Ok(response.body)
}

/// Connects, or gives up at `deadline` or after [`CONNECT_TIMEOUT`],
/// whichever comes first. std has no connect timeout for Unix sockets, so a
/// thread connects while this one waits; when it gives up, the thread ends
/// with the connect and drops the stream.
pub fn connect(socket: &Path, deadline: Instant) -> anyhow::Result<UnixStream> {
    let deadline = deadline.min(Instant::now() + CONNECT_TIMEOUT);
    let (sender, receiver) = mpsc::channel();
    let target = socket.to_path_buf();
    std::thread::spawn(move || {
        let _ = sender.send(UnixStream::connect(target));
    });
    let connected = match receiver.recv_timeout(left(deadline)?) {
        Ok(result) => result.map_err(anyhow::Error::from),
        Err(_) => Err(TimedOut.into()),
    };
    connected.with_context(|| format!("connecting to {}", socket.display()))
}

/// The time until `deadline`, or [`TimedOut`] once it has passed.
fn left(deadline: Instant) -> Result<Duration, TimedOut> {
    deadline
        .checked_duration_since(Instant::now())
        .filter(|left| !left.is_zero())
        .ok_or(TimedOut)
}

#[derive(Debug, PartialEq, Eq)]
pub struct Response {
    pub status: u16,
    pub body: Vec<u8>,
}

/// Parses a whole response: status line, headers, then a body framed by
/// chunked transfer encoding, by Content-Length, or by the end of the stream.
pub fn parse_response(raw: &[u8]) -> anyhow::Result<Response> {
    let split = find(raw, b"\r\n\r\n").context("no end of headers")?;
    let head = std::str::from_utf8(&raw[..split]).context("headers are not UTF-8")?;
    let rest = &raw[split + 4..];
    let mut lines = head.split("\r\n");
    let status_line = lines.next().unwrap_or_default();
    let status = status_line
        .split(' ')
        .nth(1)
        .and_then(|code| code.parse().ok())
        .with_context(|| format!("bad status line {status_line:?}"))?;

    let mut chunked = false;
    let mut length = None;
    for line in lines {
        let Some((name, value)) = line.split_once(':') else {
            bail!("bad header line {line:?}");
        };
        let value = value.trim();
        if name.eq_ignore_ascii_case("transfer-encoding") {
            chunked = value.to_ascii_lowercase().contains("chunked");
        } else if name.eq_ignore_ascii_case("content-length") {
            length = Some(value.parse::<usize>().context("bad Content-Length")?);
        }
    }

    let body = match (chunked, length) {
        (true, _) => decode_chunked(rest)?,
        (false, Some(length)) => {
            ensure!(
                rest.len() >= length,
                "body ends after {} of {length} bytes",
                rest.len()
            );
            rest[..length].to_vec()
        }
        (false, None) => rest.to_vec(),
    };
    Ok(Response { status, body })
}

fn decode_chunked(mut rest: &[u8]) -> anyhow::Result<Vec<u8>> {
    let mut body = Vec::new();
    loop {
        let line_end = find(rest, b"\r\n").context("chunk size line has no end")?;
        let size_line =
            std::str::from_utf8(&rest[..line_end]).context("chunk size is not UTF-8")?;
        let size_hex = size_line.split(';').next().unwrap_or_default().trim();
        let size = usize::from_str_radix(size_hex, 16)
            .with_context(|| format!("bad chunk size {size_hex:?}"))?;
        rest = &rest[line_end + 2..];
        if size == 0 {
            return Ok(body);
        }
        let end = size.checked_add(2).context("chunk size overflows")?;
        ensure!(rest.len() >= end, "chunk ends early");
        body.extend_from_slice(&rest[..size]);
        ensure!(
            &rest[size..end] == b"\r\n",
            "chunk has no CRLF after its data"
        );
        rest = &rest[end..];
    }
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}
