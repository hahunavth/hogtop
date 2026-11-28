//! The worktree of a folder: the nearest folder at or above it that has a
//! `.git` file (a linked worktree) or folder.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::model::Worktree;

/// Caches the answer for every folder it visits, so processes that share a
/// cwd, or a parent of it, cost one lookup.
#[derive(Default)]
pub struct Worktrees {
    cache: HashMap<PathBuf, Option<Worktree>>,
}

impl Worktrees {
    pub fn of(&mut self, folder: &Path) -> Option<Worktree> {
        if let Some(known) = self.cache.get(folder) {
            return known.clone();
        }
        let found = if folder.join(".git").exists() {
            Some(Worktree {
                root: folder.to_path_buf(),
            })
        } else {
            folder.parent().and_then(|parent| self.of(parent))
        };
        self.cache.insert(folder.to_path_buf(), found.clone());
        found
    }
}
