//! The container runtime shims hogtop knows. With native Docker or Podman on
//! Linux, a container's processes are host processes below its shim. A new
//! runtime is one row.

use super::process::Proc;

pub struct ShimRow {
    /// The name its process runs as, see [`Proc::executables`].
    pub executable: &'static str,
    /// The flags whose value is the id of the container it runs.
    pub id_flags: &'static [&'static str],
}

pub const SHIMS: &[ShimRow] = &[
    ShimRow {
        executable: "containerd-shim-runc-v2",
        id_flags: &["-id", "--id"],
    },
    ShimRow {
        executable: "conmon",
        id_flags: &["-c", "--cid"],
    },
];

/// The id of the container this process runs, if it is a runtime shim.
pub fn shim_container(process: &Proc) -> Option<&str> {
    let row = SHIMS
        .iter()
        .find(|row| process.executables().any(|name| name == row.executable))?;
    let mut args = process.argv.iter().skip(1).map(String::as_str);
    while let Some(arg) = args.next() {
        let (flag, inline) = match arg.split_once('=') {
            Some((flag, value)) => (flag, Some(value)),
            None => (arg, None),
        };
        if row.id_flags.contains(&flag) {
            return inline.or_else(|| args.next());
        }
    }
    None
}
