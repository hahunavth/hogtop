//! With native Docker or Podman on Linux, a container's processes are host
//! processes below its shim.

use super::process::Proc;

pub struct ShimRow {
    pub executable: &'static str,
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

pub fn shim_container(process: &Proc) -> Option<&str> {
    let row = SHIMS.iter().find(|row| process.runs_as(row.executable))?;
    let mut args = process.args();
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
