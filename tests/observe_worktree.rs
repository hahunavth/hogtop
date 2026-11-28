//! The worktree of a folder, and the owner of the calling process.

use std::path::Path;

use hogtop::model::Worktree;
use hogtop::observe::{Worktrees, current_owner};

fn worktree(root: &Path) -> Option<Worktree> {
    Some(Worktree {
        root: root.to_path_buf(),
    })
}

#[test]
fn the_worktree_is_the_nearest_folder_with_a_git_file_or_folder() {
    let base = tempfile::tempdir().unwrap();
    let main = base.path().join("main");
    let linked = base.path().join("main/.worktrees/feature");
    std::fs::create_dir_all(main.join(".git")).unwrap();
    std::fs::create_dir_all(main.join("packages/api/src")).unwrap();
    std::fs::create_dir_all(linked.join("src")).unwrap();
    std::fs::write(
        linked.join(".git"),
        "gitdir: ../../.git/worktrees/feature\n",
    )
    .unwrap();
    std::fs::create_dir_all(base.path().join("plain/sub")).unwrap();

    let mut worktrees = Worktrees::default();
    assert_eq!(
        worktrees.of(&main.join("packages/api/src")),
        worktree(&main)
    );
    assert_eq!(worktrees.of(&main), worktree(&main));
    assert_eq!(worktrees.of(&linked.join("src")), worktree(&linked));
    assert_eq!(worktrees.of(&base.path().join("plain/sub")), None);
}

#[test]
fn the_current_owner_has_the_worktree_of_the_cwd() {
    // A temp repository, so the test also passes in a checkout without `.git`.
    // The other test in this file uses absolute paths only, so the cwd change is safe.
    let base = tempfile::tempdir().unwrap();
    let repo = std::fs::canonicalize(base.path()).unwrap().join("repo");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    std::fs::create_dir_all(repo.join("packages/api")).unwrap();

    let before = std::env::current_dir().unwrap();
    std::env::set_current_dir(repo.join("packages/api")).unwrap();
    let owner = current_owner();
    std::env::set_current_dir(before).unwrap();

    assert_eq!(owner.worktree, worktree(&repo));
}
