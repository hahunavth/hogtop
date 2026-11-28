//! Cores, memory and swap.

use sysinfo::{MemoryRefreshKind, System};

use crate::model::{Bytes, Cores, DockerVm, Machine, Usage};

/// The machine as of now. `docker_vm` comes from the engine, when it answered.
pub fn read(system: &mut System, docker_vm: Option<DockerVm>) -> Machine {
    system.refresh_memory_specifics(MemoryRefreshKind::everything());
    Machine {
        cores: cores(),
        memory: Usage {
            used: Bytes(system.used_memory()),
            total: Bytes(system.total_memory()),
        },
        swap: Usage {
            used: Bytes(system.used_swap()),
            total: Bytes(system.total_swap()),
        },
        docker_vm,
    }
}

/// Logical cores. Apple silicon reports performance cores as perflevel 0 and
/// efficiency cores as perflevel 1; other machines report every core as performance.
pub fn cores() -> Cores {
    #[cfg(target_os = "macos")]
    if let Some(performance) = sysctl_u32(c"hw.perflevel0.logicalcpu") {
        return Cores {
            performance,
            efficiency: sysctl_u32(c"hw.perflevel1.logicalcpu").unwrap_or(0),
        };
    }
    Cores {
        performance: std::thread::available_parallelism().map_or(1, |count| count.get() as u32),
        efficiency: 0,
    }
}

#[cfg(target_os = "macos")]
fn sysctl_u32(name: &std::ffi::CStr) -> Option<u32> {
    use std::ffi::{c_char, c_int, c_void};

    unsafe extern "C" {
        fn sysctlbyname(
            name: *const c_char,
            oldp: *mut c_void,
            oldlenp: *mut usize,
            newp: *mut c_void,
            newlen: usize,
        ) -> c_int;
    }

    let mut value: u32 = 0;
    let mut length = std::mem::size_of::<u32>();
    // SAFETY: `name` is NUL-terminated, and `value` is a writable buffer of `length` bytes.
    let status = unsafe {
        sysctlbyname(
            name.as_ptr(),
            (&raw mut value).cast(),
            &mut length,
            std::ptr::null_mut(),
            0,
        )
    };
    (status == 0 && length == std::mem::size_of::<u32>()).then_some(value)
}
