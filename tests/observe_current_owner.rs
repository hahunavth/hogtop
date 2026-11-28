use hogtop::model::Worktree;
use hogtop::observe::current_owner;

#[test]
fn the_current_owner_has_the_worktree_of_the_cwd() {
    let base = tempfile::tempdir().unwrap();
    let repo = std::fs::canonicalize(base.path()).unwrap().join("repo");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    std::fs::create_dir_all(repo.join("packages/api")).unwrap();

    let before = std::env::current_dir().unwrap();
    std::env::set_current_dir(repo.join("packages/api")).unwrap();
    let owner = current_owner();
    std::env::set_current_dir(before).unwrap();

    assert_eq!(owner.worktree, Some(Worktree { root: repo }));
}
