use std::hint::black_box;
use std::process;
use std::thread;

const USAGE: &str = "usage: bench-suite --work <units> --memory-mb <mib>";
const UNIT_ITERATIONS: u64 = 1_000_000;

fn main() {
    let mut args = std::env::args().skip(1);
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

    for handle in handles {
        if handle.join().is_err() {
            process::exit(1);
        }
    }

    eprintln!("bench-suite: workers={workers} work={work} memory={memory_mb}MiB");
}

fn usage() -> ! {
    eprintln!("{USAGE}");
    process::exit(2)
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

fn run_worker(units: u64, memory_mb: u64) {
    let mut buffer = vec![0u8; memory_mb as usize * 1024 * 1024];
    for offset in (0..buffer.len()).step_by(4096) {
        buffer[offset] = 1;
    }
    if let Some(last) = buffer.last_mut() {
        *last = 1;
    }

    let mut state = 0x9E37_79B9_7F4A_7C15u64;
    let mut checksum = 0u64;
    for _ in 0..units {
        for _ in 0..UNIT_ITERATIONS {
            state ^= state >> 12;
            state ^= state << 25;
            state ^= state >> 27;
            checksum = checksum.wrapping_add(state.wrapping_mul(0x2545_F491_4F6C_DD1D));
        }
    }

    // Without black_box nothing reads the checksum or the buffer, and the compiler drops the work.
    black_box((checksum, &buffer));
}
