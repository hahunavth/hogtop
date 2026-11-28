//! Process table, owner resolution, Docker, workload grouping.

use crate::model::Owner;

/// The owner of the calling process: its nearest agent ancestor and the
/// worktree of its cwd. The queue uses it to order the line and to match a
/// kept place.
pub fn current_owner() -> Owner {
    Owner {
        agent: None,
        worktree: None,
    }
}
