use std::hint::black_box;
use std::process;
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

const USAGE: &str = "usage: bench-suite --work <units> --memory-mb <mib> | --cpus";
const UNIT_ITERATIONS: u64 = 1_000_000;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|arg| arg == "--cpus") {
        println!("{}", reported_cpus());
        return;
    }

    let mut args = args.into_iter();
    let mut work: Option<u64> = None;
    let mut memory_mb: Option<u64> = None;

    while let Some(arg) = args.next() {
        let slot = match arg.as_str() {
            "--work" => &mut work,
            "--memory-mb" => &mut memory_mb,
            _ => usage(),
        };
        let value = args.next().unwrap_or_else(|| usage());
        let parsed = value.parse::<u64>().unwrap_or_else(|_| usage());
        *slot = Some(parsed);
    }

    let Some(work) = work.filter(|&units| units > 0) else {
        usage()
    };
    let Some(memory_mb) = memory_mb else { usage() };

    let workers = worker_count();
    let base = work / workers as u64;
    let extra = work % workers as u64;

    let mut handles = Vec::with_capacity(workers);
    for index in 0..workers {
        let units = base + u64::from((index as u64) < extra);
        handles.push(thread::spawn(move || run_worker(units, memory_mb)));
    }

    for (index, handle) in handles.into_iter().enumerate() {
        let Ok((start, end)) = handle.join() else {
            process::exit(1)
        };
        eprintln!("bench-suite: worker={index} start={start:.6} end={end:.6}");
    }

    eprintln!("bench-suite: workers={workers} work={work} memory={memory_mb}MiB");
}

fn usage() -> ! {
    eprintln!("{USAGE}");
    process::exit(2)
}

fn reported_cpus() -> usize {
    thread::available_parallelism().map_or(1, |cpus| cpus.get())
}

fn worker_count() -> usize {
    if let Ok(value) = std::env::var("HOGTOP_CPUS") {
        if let Ok(cpus) = value.parse::<usize>() {
            if cpus > 0 {
                return cpus;
            }
        }
    }
    thread::available_parallelism().map_or(1, |cpus| cpus.get().saturating_sub(1).max(1))
}

fn now_secs() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |elapsed| elapsed.as_secs_f64())
}

fn xorshift(mut state: u64) -> u64 {
    state ^= state >> 12;
    state ^= state << 25;
    state ^= state >> 27;
    state
}

fn buffer_checksum(buffer: &[u8]) -> u64 {
    buffer
        .as_chunks::<8>()
        .0
        .iter()
        .fold(0, |acc, chunk| acc ^ u64::from_ne_bytes(*chunk))
}

fn run_worker(units: u64, memory_mb: u64) -> (f64, f64) {
    let start = now_secs();
    let mut buffer = vec![0u8; memory_mb as usize * 1024 * 1024];
    let mut state = 0x9E37_79B9_7F4A_7C15u64;
    for chunk in buffer.as_chunks_mut::<8>().0 {
        state = xorshift(state);
        *chunk = state.to_ne_bytes();
    }

    let mut checksum = 0u64;
    for unit in 0..units {
        for _ in 0..UNIT_ITERATIONS {
            state = xorshift(state);
            checksum = checksum.wrapping_add(state.wrapping_mul(0x2545_F491_4F6C_DD1D));
        }
        if (unit + 1) % 64 == 0 {
            checksum ^= buffer_checksum(&buffer);
        }
    }
    checksum ^= buffer_checksum(&buffer);
    let end = now_secs();

    // Without black_box nothing reads the checksum or the buffer, and the compiler drops the work.
    black_box((checksum, &buffer));
    (start, end)
}
