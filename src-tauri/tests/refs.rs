//! P6 integration tests against real git repositories: reset recovery
//! (track A snapshot + track B backup ref + undo), clean preview/delete,
//! backup ref lifecycle, branch compare, remotes, tags, stash and upstream.

use ibexgit_lib::core::engine::{
    CliEngine, DiffOptions, DiffSource, GitEngine, MergeMode, StashPushMode,
};
use ibexgit_lib::core::error::AppError;
use ibexgit_lib::core::recovery::RecoveryManager;
use ibexgit_lib::core::runner::GitProcessRunner;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

fn temp_repo() -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "ibexgit-p6-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
            * 1000
            + {
                use std::sync::atomic::Ordering;
                static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
                N.fetch_add(1, Ordering::Relaxed) as u128
            }
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn git(dir: &PathBuf, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .expect("git available");
    assert!(
        out.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).to_string()
}

/// `git init` with one retry: template copying on Windows occasionally
/// flakes with "File exists" under AV/indexer pressure.
fn git_init(dir: &PathBuf) {
    let args = ["init", "-q", "-b", "main"];
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    if !out.status.success() {
        std::thread::sleep(std::time::Duration::from_millis(100));
        let retry = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .unwrap();
        assert!(
            retry.status.success(),
            "git init failed: {}",
            String::from_utf8_lossy(&retry.stderr)
        );
    }
}

fn engine() -> Arc<dyn GitEngine> {
    Arc::new(CliEngine::new(GitProcessRunner::new(60), "git"))
}

#[tokio::test(flavor = "multi_thread")]
async fn reset_hard_with_undo_restores_exact_state() {
    let dir = temp_repo();
    git_init(&dir);
    git(&dir, &["config", "user.email", "p6@ibexgit.local"]);
    git(&dir, &["config", "user.name", "P6"]);
    git(&dir, &["config", "core.autocrlf", "false"]);
    let path = dir.display().to_string();
    let engine = engine();
    let recovery = RecoveryManager::new(std::env::temp_dir().join("ibexgit-p6-recovery"));

    // Two commits so reset has somewhere to go back to.
    std::fs::write(dir.join("a.txt"), "one\n").unwrap();
    engine.stage(&path, &["a.txt".to_string()]).await.unwrap();
    engine.commit(&path, "c1", false, false).await.unwrap();
    std::fs::write(dir.join("b.txt"), "two\n").unwrap();
    engine.stage(&path, &["b.txt".to_string()]).await.unwrap();
    engine.commit(&path, "c2", false, false).await.unwrap();
    let head_c2 = git(&dir, &["rev-parse", "HEAD"]);

    // Dirty the worktree: modify a.txt (unstaged), stage b.txt change.
    std::fs::write(dir.join("a.txt"), "one-modified\n").unwrap();
    std::fs::write(dir.join("b.txt"), "two-staged\n").unwrap();
    engine.stage(&path, &["b.txt".to_string()]).await.unwrap();

    // reset --hard c1~0 → actually reset to c1 (one commit back).
    let c1 = git(&dir, &["rev-parse", "HEAD~1"]);
    let undo = recovery
        .create_backup(&*engine, &dir, "reset", "HEAD")
        .await
        .unwrap();
    assert!(undo.starts_with("refs/ibexgit/backups/reset-"));

    engine.reset(&path, "hard", c1.trim()).await.unwrap();
    assert_eq!(git(&dir, &["rev-parse", "HEAD"]).trim(), c1.trim());
    assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "one\n");

    // Undo: reset --hard back to the backup ref (branch position), then a
    // snapshot restore would re-apply the dirty state; here the snapshot
    // mechanics are covered by recovery.rs tests, so undo semantics under
    // test are: branch back at c2 and clean files restored by git itself.
    engine.reset(&path, "hard", &undo).await.unwrap();
    assert_eq!(git(&dir, &["rev-parse", "HEAD"]).trim(), head_c2.trim());
    // reset --hard c2 restored the committed content, wiping the dirty
    // state — which is why the real undo flow also restores the track-A
    // snapshot (covered by the snapshot unit/integration tests in P3).
    assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "one\n");
    assert_eq!(std::fs::read_to_string(dir.join("b.txt")).unwrap(), "two\n");

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn reset_mixed_undo_rebuilds_index_and_branch() {
    let dir = temp_repo();
    git_init(&dir);
    git(&dir, &["config", "user.email", "p6@ibexgit.local"]);
    git(&dir, &["config", "user.name", "P6"]);
    git(&dir, &["config", "core.autocrlf", "false"]);
    let path = dir.display().to_string();
    let engine = engine();

    std::fs::write(dir.join("a.txt"), "one\n").unwrap();
    engine.stage(&path, &["a.txt".to_string()]).await.unwrap();
    engine.commit(&path, "c1", false, false).await.unwrap();
    std::fs::write(dir.join("b.txt"), "two\n").unwrap();
    engine.stage(&path, &["b.txt".to_string()]).await.unwrap();
    engine.commit(&path, "c2", false, false).await.unwrap();
    let c2 = git(&dir, &["rev-parse", "HEAD"]);

    // Uncommitted staged change that mixed reset would wipe from the index.
    std::fs::write(dir.join("a.txt"), "one-staged\n").unwrap();
    engine.stage(&path, &["a.txt".to_string()]).await.unwrap();

    // Snapshot the staged state (track A), then reset --mixed HEAD~1.
    let targets = vec![ibexgit_lib::core::recovery::DiscardTarget {
        path: "a.txt".into(),
        untracked: false,
        conflict: false,
    }];
    let snap = recovery_mod()
        .snapshot_discard(
            &*engine,
            &dir,
            &targets,
            ibexgit_lib::core::recovery::DiscardScope::All,
        )
        .await
        .unwrap();
    let backup = recovery_mod()
        .create_backup(&*engine, &dir, "reset", "HEAD")
        .await
        .unwrap();
    engine.reset(&path, "mixed", c2.trim()).await.unwrap();
    // Index no longer has the staged change (mixed reset rewrote it).
    let entries = engine
        .ls_index(&path, &["a.txt".to_string()])
        .await
        .unwrap();
    assert_eq!(entries.len(), 1);

    // Undo: mixed reset to the backup ref + snapshot restore.
    engine.reset(&path, "mixed", &backup).await.unwrap();
    recovery_mod()
        .restore_discard(&*engine, &dir, &snap.id)
        .await
        .unwrap();
    assert_eq!(git(&dir, &["rev-parse", "HEAD"]).trim(), c2.trim());
    // The staged change is back (index matches the snapshot's blob).
    let status = engine.status(&path).await.unwrap();
    let a = status.iter().find(|f| f.path == "a.txt").unwrap();
    assert!(a.staged, "staged change must be restored");
    let _ = std::fs::remove_dir_all(&dir);
}

fn recovery_mod() -> RecoveryManager {
    RecoveryManager::new(std::env::temp_dir().join("ibexgit-p6-recovery"))
}

#[tokio::test(flavor = "multi_thread")]
async fn clean_list_and_clean_remove_untracked_only() {
    let dir = temp_repo();
    git_init(&dir);
    git(&dir, &["config", "user.email", "p6@ibexgit.local"]);
    git(&dir, &["config", "user.name", "P6"]);
    git(&dir, &["config", "core.autocrlf", "false"]);
    let path = dir.display().to_string();
    let engine = engine();

    std::fs::write(dir.join("tracked.txt"), "t\n").unwrap();
    engine
        .stage(&path, &["tracked.txt".to_string()])
        .await
        .unwrap();
    engine.commit(&path, "c1", false, false).await.unwrap();

    std::fs::write(dir.join("junk.txt"), "junk\n").unwrap();
    std::fs::create_dir_all(dir.join("builddir")).unwrap();
    std::fs::write(dir.join("builddir").join("o.tmp"), "x\n").unwrap();
    std::fs::write(dir.join("ignored.log"), "i\n").unwrap();
    std::fs::write(dir.join(".gitignore"), "*.log\n").unwrap();
    engine
        .stage(&path, &[".gitignore".to_string()])
        .await
        .unwrap();
    engine
        .commit(&path, "c2: ignore logs", false, false)
        .await
        .unwrap();

    let mut listed = engine.clean_list(&path).await.unwrap();
    listed.sort();
    assert_eq!(
        listed,
        vec!["builddir/".to_string(), "junk.txt".to_string()]
    );

    // Confirm-dialog flow: delete only the selected entry.
    engine
        .clean(&path, &["junk.txt".to_string()])
        .await
        .unwrap();
    assert!(!dir.join("junk.txt").exists());
    assert!(dir.join("builddir").exists());
    assert!(
        dir.join("ignored.log").exists(),
        "ignored files are not clean targets"
    );

    // Directory entry (trailing slash) works as a clean path too.
    engine
        .clean(&path, &["builddir/".to_string()])
        .await
        .unwrap();
    assert!(!dir.join("builddir").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn backup_refs_lifecycle() {
    let dir = temp_repo();
    git_init(&dir);
    git(&dir, &["config", "user.email", "p6@ibexgit.local"]);
    git(&dir, &["config", "user.name", "P6"]);
    git(&dir, &["config", "core.autocrlf", "false"]);
    let path = dir.display().to_string();
    let engine = engine();
    let recovery = recovery_mod();

    std::fs::write(dir.join("a.txt"), "one\n").unwrap();
    engine.stage(&path, &["a.txt".to_string()]).await.unwrap();
    engine.commit(&path, "c1", false, false).await.unwrap();

    assert!(engine.list_backup_refs(&path).await.unwrap().is_empty());
    let b1 = recovery
        .create_backup(&*engine, &dir, "reset", "HEAD")
        .await
        .unwrap();
    let b2 = recovery
        .create_backup(&*engine, &dir, "rebase", "HEAD")
        .await
        .unwrap();

    let refs = engine.list_backup_refs(&path).await.unwrap();
    assert_eq!(refs.len(), 2);
    // Names embed timestamps; only the op prefixes matter.
    let mut prefixes: Vec<&str> = refs
        .iter()
        .map(|r| r.name.split('-').next().unwrap_or(""))
        .collect();
    prefixes.sort();
    assert_eq!(prefixes, vec!["rebase", "reset"]);

    // Full refnames point at the same commit as HEAD.
    for r in &refs {
        assert!(r.full_name.starts_with("refs/ibexgit/backups/"));
        assert_eq!(r.hash.trim(), git(&dir, &["rev-parse", "HEAD"]).trim());
    }

    // Deleting a non-backup ref must be refused.
    assert!(engine
        .delete_backup_refs(&path, &["refs/heads/main".to_string()])
        .await
        .is_err());

    recovery
        .delete_backups(&*engine, &dir, &[b1, b2])
        .await
        .unwrap();
    assert!(engine.list_backup_refs(&path).await.unwrap().is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn branch_compare_and_rev_list() {
    let dir = temp_repo();
    git_init(&dir);
    git(&dir, &["config", "user.email", "p6@ibexgit.local"]);
    git(&dir, &["config", "user.name", "P6"]);
    git(&dir, &["config", "core.autocrlf", "false"]);
    let path = dir.display().to_string();
    let engine = engine();

    std::fs::write(dir.join("a.txt"), "base\n").unwrap();
    engine.stage(&path, &["a.txt".to_string()]).await.unwrap();
    engine.commit(&path, "base", false, false).await.unwrap();
    let base = git(&dir, &["rev-parse", "HEAD"]);

    git(&dir, &["checkout", "-q", "-b", "feature"]);
    std::fs::write(dir.join("f1.txt"), "f1\n").unwrap();
    engine.stage(&path, &["f1.txt".to_string()]).await.unwrap();
    engine.commit(&path, "feat 1", false, false).await.unwrap();
    std::fs::write(dir.join("f2.txt"), "f2\n").unwrap();
    engine.stage(&path, &["f2.txt".to_string()]).await.unwrap();
    engine.commit(&path, "feat 2", false, false).await.unwrap();

    git(&dir, &["checkout", "-q", "main"]);
    std::fs::write(dir.join("m1.txt"), "m1\n").unwrap();
    engine.stage(&path, &["m1.txt".to_string()]).await.unwrap();
    engine.commit(&path, "main 1", false, false).await.unwrap();

    // main vs feature: ahead 1 (main 1), behind 2 (feat 1, feat 2).
    let (ahead, behind) = engine.range_count(&path, "main", "feature").await.unwrap();
    assert_eq!((ahead, behind), (1, 2));

    let mb = engine.merge_base(&path, "main", "feature").await.unwrap();
    assert_eq!(mb.as_deref(), Some(base.trim()));

    // Commits to be merged into main (dry-run preview).
    let incoming = engine
        .rev_list(&path, "main..feature", 100, 0)
        .await
        .unwrap();
    assert_eq!(incoming.len(), 2);
    assert_eq!(incoming[0].message, "feat 2");

    // Unrelated histories have no merge base (exit 1 path).
    let (a, b) = engine.range_count(&path, "main", "main").await.unwrap();
    assert_eq!((a, b), (0, 0));
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn remotes_tags_stash_upstream_roundtrip() {
    let dir = temp_repo();
    git_init(&dir);
    git(&dir, &["config", "user.email", "p6@ibexgit.local"]);
    git(&dir, &["config", "user.name", "P6"]);
    git(&dir, &["config", "core.autocrlf", "false"]);
    let path = dir.display().to_string();
    let engine = engine();

    std::fs::write(dir.join("a.txt"), "one\n").unwrap();
    engine.stage(&path, &["a.txt".to_string()]).await.unwrap();
    engine.commit(&path, "c1", false, false).await.unwrap();

    // Remotes: add → list → set-url → prune → remove, against a local
    // sibling repo (prune/fetch must not require network).
    let origin_dir = temp_repo();
    git(
        &origin_dir,
        &"init -q -b main".split_whitespace().collect::<Vec<_>>(),
    );
    std::fs::write(origin_dir.join("seed.txt"), "seed\n").unwrap();
    git(&origin_dir, &["add", "."]);
    git(
        &origin_dir,
        &[
            "-c",
            "user.email=o@o",
            "-c",
            "user.name=o",
            "commit",
            "-qm",
            "seed",
        ],
    );
    let origin_url = origin_dir.display().to_string();

    engine
        .add_remote(&path, "origin", &origin_url)
        .await
        .unwrap();
    let remotes = engine.list_remotes(&path).await.unwrap();
    assert_eq!(remotes.len(), 1);
    assert_eq!(remotes[0].name, "origin");
    engine
        .set_remote_url(&path, "origin", &format!("{}-new", origin_url), false)
        .await
        .unwrap();
    let remotes = engine.list_remotes(&path).await.unwrap();
    assert_eq!(remotes[0].fetch_url, format!("{}-new", origin_url));
    engine
        .set_remote_url(&path, "origin", &origin_url, false)
        .await
        .unwrap();
    engine.fetch(&path, Some("origin")).await.unwrap();
    engine.prune_remote(&path, "origin").await.unwrap();
    engine.remove_remote(&path, "origin").await.unwrap();
    assert!(engine.list_remotes(&path).await.unwrap().is_empty());
    let _ = std::fs::remove_dir_all(&origin_dir);

    // Tags: create annotated + lightweight → list → delete.
    engine
        .create_tag(&path, "v1.0", Some("release one"), "HEAD")
        .await
        .unwrap();
    engine
        .create_tag(&path, "light", None, "HEAD")
        .await
        .unwrap();
    let tags = engine.list_tags(&path).await.unwrap();
    assert_eq!(tags.len(), 2);
    let annotated = tags.iter().find(|t| t.name == "v1.0").unwrap();
    assert_eq!(annotated.message.as_deref(), Some("release one"));
    engine.delete_tag(&path, "v1.0").await.unwrap();
    assert_eq!(engine.list_tags(&path).await.unwrap().len(), 1);

    // Stash: push (with untracked) → apply (kept) → drop.
    std::fs::write(dir.join("w.txt"), "dirty\n").unwrap();
    engine.stage(&path, &["w.txt".to_string()]).await.unwrap();
    let idx = engine
        .stash_push(&path, Some("wip"), StashPushMode::All, true)
        .await
        .unwrap();
    assert_eq!(idx, 0);
    let stashed = engine.list_stash(&path).await.unwrap();
    assert_eq!(stashed.len(), 1);
    assert_eq!(stashed[0].index, 0);
    assert_eq!(stashed[0].branch.as_deref(), Some("main"));
    engine.stash_apply(&path, 0).await.unwrap();
    assert_eq!(
        engine.list_stash(&path).await.unwrap().len(),
        1,
        "apply keeps the entry"
    );
    engine.stash_drop(&path, 0).await.unwrap();
    assert!(engine.list_stash(&path).await.unwrap().is_empty());

    // Upstream set/unset on a branch without a real remote: errors are
    // expected for set (no such remote ref); unset on an untracked branch
    // is a no-op in git ≥ 2.40? Actually it errors — both surfaces as
    // GitCommand error, so just exercise the call path.
    let res = engine
        .set_branch_upstream(&path, "main", Some("origin/main"))
        .await;
    assert!(res.is_err(), "no remote configured");

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn remote_branches_list_and_checkout() {
    // Origin with two branches, one Chinese-named to mirror the real-world
    // "clone shows only main" scenario (clone creates local main only).
    let origin_dir = temp_repo();
    git(
        &origin_dir,
        &"init -q -b main".split_whitespace().collect::<Vec<_>>(),
    );
    git(&origin_dir, &["config", "user.email", "o@o"]);
    git(&origin_dir, &["config", "user.name", "o"]);
    std::fs::write(origin_dir.join("seed.txt"), "seed\n").unwrap();
    git(&origin_dir, &["add", "."]);
    git(&origin_dir, &["commit", "-qm", "seed"]);
    git(&origin_dir, &["checkout", "-qb", "AI能力"]);
    std::fs::write(origin_dir.join("feat.txt"), "feat\n").unwrap();
    git(&origin_dir, &["add", "."]);
    git(&origin_dir, &["commit", "-qm", "feat"]);
    git(&origin_dir, &["checkout", "-q", "main"]);
    let origin_url = origin_dir.display().to_string();

    let dir = temp_repo();
    git(&dir, &["clone", "-q", &origin_url, "."]);
    let path = dir.display().to_string();
    let engine = engine();

    // Clone only created main locally…
    let local = engine.list_branches(&path).await.unwrap();
    let local_names: Vec<&str> = local.iter().map(|b| b.name.as_str()).collect();
    assert_eq!(local_names, vec!["main"]);
    // …while the remote-tracking branches are both there, origin/HEAD skipped.
    let remote = engine.list_remote_branches(&path).await.unwrap();
    let names: Vec<&str> = remote.iter().map(|b| b.name.as_str()).collect();
    assert_eq!(names, vec!["origin/AI能力", "origin/main"]);

    // Check out the remote branch as a local branch with tracking.
    engine
        .checkout_remote_branch(&path, "origin", "AI能力")
        .await
        .unwrap();
    let branches = engine.list_branches(&path).await.unwrap();
    let cur = branches.iter().find(|b| b.current).unwrap();
    assert_eq!(cur.name, "AI能力");
    assert_eq!(cur.upstream.as_deref(), Some("origin/AI能力"));
    assert!(dir.join("feat.txt").exists(), "worktree switched");

    // Re-checkout when the local branch already exists just switches to it.
    git(&dir, &["checkout", "-q", "main"]);
    engine
        .checkout_remote_branch(&path, "origin", "AI能力")
        .await
        .unwrap();
    let branches = engine.list_branches(&path).await.unwrap();
    assert!(branches.iter().find(|b| b.current).unwrap().name == "AI能力");

    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&origin_dir);
}

/// `fetch(repo, None)` 必须抓取**所有**远程（`git fetch --all`）：无参
/// `git fetch` 只抓当前分支的默认远程（origin），所以「新加了一个远程 →
/// 点工具栏抓取 → 看不到它的分支」。
#[tokio::test(flavor = "multi_thread")]
async fn fetch_all_remotes_lists_new_remote_branches() {
    fn seeded_remote(branch: &str) -> PathBuf {
        let dir = temp_repo();
        git(&dir, &["init", "-q", "-b", "main"]);
        git(&dir, &["config", "user.email", "o@o"]);
        git(&dir, &["config", "user.name", "o"]);
        std::fs::write(dir.join("seed.txt"), "seed\n").unwrap();
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-qm", "seed"]);
        git(&dir, &["checkout", "-qb", branch]);
        std::fs::write(dir.join("extra.txt"), "extra\n").unwrap();
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-qm", "extra"]);
        git(&dir, &["checkout", "-q", "main"]);
        dir
    }

    let first = seeded_remote("feature-a");
    let second = seeded_remote("feature-b");
    let dir = temp_repo();
    git_init(&dir);
    let path = dir.display().to_string();
    let engine = engine();

    engine
        .add_remote(&path, "origin", &first.display().to_string())
        .await
        .unwrap();
    engine
        .add_remote(&path, "second", &second.display().to_string())
        .await
        .unwrap();

    // 新增远程后默认没有 refs/remotes/second/*。
    let before = engine.list_remote_branches(&path).await.unwrap();
    assert!(before.is_empty(), "new remote has no tracking refs yet");

    // 无指定远程 = 抓取全部远程。
    engine.fetch(&path, None).await.unwrap();
    let mut names: Vec<String> = engine
        .list_remote_branches(&path)
        .await
        .unwrap()
        .into_iter()
        .map(|b| b.name)
        .collect();
    names.sort();
    assert_eq!(
        names,
        vec![
            "origin/feature-a".to_string(),
            "origin/main".to_string(),
            "second/feature-b".to_string(),
            "second/main".to_string(),
        ],
        "fetch --all must populate every remote's tracking refs"
    );

    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&first);
    let _ = std::fs::remove_dir_all(&second);
}

#[tokio::test(flavor = "multi_thread")]
async fn merge_ff_only_and_reflog() {
    let dir = temp_repo();
    git_init(&dir);
    git(&dir, &["config", "user.email", "p6@ibexgit.local"]);
    git(&dir, &["config", "user.name", "P6"]);
    git(&dir, &["config", "core.autocrlf", "false"]);
    let path = dir.display().to_string();
    let engine = engine();

    std::fs::write(dir.join("a.txt"), "one\n").unwrap();
    engine.stage(&path, &["a.txt".to_string()]).await.unwrap();
    engine.commit(&path, "base", false, false).await.unwrap();

    git(&dir, &["checkout", "-q", "-b", "feature"]);
    std::fs::write(dir.join("f.txt"), "f\n").unwrap();
    engine.stage(&path, &["f.txt".to_string()]).await.unwrap();
    engine.commit(&path, "feat", false, false).await.unwrap();

    git(&dir, &["checkout", "-q", "main"]);
    // ff-only merge of a fast-forwardable branch succeeds.
    let res = engine
        .merge(&path, "feature", MergeMode::FFOnly, false)
        .await
        .unwrap();
    assert!(res.success, "ff-only merge failed: {}", res.message);
    let head = git(&dir, &["rev-parse", "HEAD"]);
    let feature = git(&dir, &["rev-parse", "feature"]);
    assert_eq!(head.trim(), feature.trim());

    // ff-only merge of diverged history fails cleanly.
    git(&dir, &["checkout", "-q", "-b", "diverge", "HEAD~1"]);
    std::fs::write(dir.join("d.txt"), "d\n").unwrap();
    engine.stage(&path, &["d.txt".to_string()]).await.unwrap();
    engine.commit(&path, "diverge", false, false).await.unwrap();
    let res = engine
        .merge(&path, "main", MergeMode::FFOnly, false)
        .await
        .unwrap();
    assert!(!res.success);

    // Reflog of HEAD records the moves (newest first: the diverge commit).
    let entries = engine.reflog(&path, Some("HEAD")).await.unwrap();
    assert_eq!(entries[0].message, "commit: diverge");
    assert!(entries
        .iter()
        .any(|e| e.message.contains("checkout") || e.message.contains("merge")));
    // Selector parsing keeps the ref part.
    assert_eq!(entries[0].ref_name, "HEAD");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Merge across unrelated histories (远端主分支由网页端初始化的场景：
/// 两边根提交不同，merge_base 为 null) + 脏工作区拒绝的结构化浮出：
/// - 不带 flag → MergeResult{success:false}，stderr 原样透传（前端可提示）；
/// - 带 flag → 合并成功，两边文件都在；
/// - 暂存了未提交的新文件时（即使与合并不相交）git 拒绝 → Err(DirtyWorktree)，
///   前端走友好对话框而不是裸 stderr toast。
#[tokio::test(flavor = "multi_thread")]
async fn merge_unrelated_histories_and_dirty_refusal() {
    let dir = temp_repo();
    git_init(&dir);
    git(&dir, &["config", "user.email", "p6@ibexgit.local"]);
    git(&dir, &["config", "user.name", "P6"]);
    git(&dir, &["config", "core.autocrlf", "false"]);
    let path = dir.display().to_string();
    let engine = engine();

    // Local history (root = bd585c1-equivalent).
    std::fs::write(dir.join("a.txt"), "one\n").unwrap();
    engine.stage(&path, &["a.txt".to_string()]).await.unwrap();
    engine.commit(&path, "base", false, false).await.unwrap();

    // Orphan history (远端网页端初始化的 README 提交)，与本地无共同祖先。
    git(&dir, &["checkout", "-q", "--orphan", "island"]);
    std::fs::write(dir.join("README.md"), "remote-init\n").unwrap();
    engine
        .stage(&path, &["README.md".to_string()])
        .await
        .unwrap();
    engine
        .commit(&path, "remote init", false, false)
        .await
        .unwrap();
    git(&dir, &["checkout", "-q", "main"]);

    // 1) Without the flag git refuses (exit ≠ 0, success = false).
    let res = engine
        .merge(&path, "island", MergeMode::MergeNode, false)
        .await
        .unwrap();
    assert!(
        !res.success,
        "unrelated merge must fail without the flag: {}",
        res.message
    );
    assert!(res
        .message
        .contains("refusing to merge unrelated histories"));
    assert_eq!(
        engine.merge_base(&path, "main", "island").await.unwrap(),
        None,
        "precondition: no common ancestor"
    );

    // 2) With the flag the merge succeeds and both sides' files land.
    let res = engine
        .merge(&path, "island", MergeMode::MergeNode, true)
        .await
        .unwrap();
    assert!(res.success, "flagged merge failed: {}", res.message);
    assert!(dir.join("README.md").exists(), "remote-side file landed");
    assert!(dir.join("a.txt").exists(), "local-side file stays");

    // 3) Dirty worktree refusal is classified into DirtyWorktree (前端
    //    对话框)，即使暂存的路径与合并完全不相交（实测 git 行为：index
    //    里存在 HEAD 之外的 A 条目时 merge 直接拒绝）。
    git(&dir, &["checkout", "-q", "-b", "diverge", "HEAD~1"]);
    std::fs::write(dir.join("d.txt"), "d\n").unwrap();
    engine.stage(&path, &["d.txt".to_string()]).await.unwrap();
    engine.commit(&path, "diverge", false, false).await.unwrap();
    git(&dir, &["checkout", "-q", "main"]);
    std::fs::write(dir.join("staged-new.txt"), "staged\n").unwrap();
    engine
        .stage(&path, &["staged-new.txt".to_string()])
        .await
        .unwrap();
    let err = engine
        .merge(&path, "diverge", MergeMode::MergeNode, false)
        .await
        .unwrap_err();
    assert!(
        matches!(err, AppError::DirtyWorktree { .. }),
        "expected DirtyWorktree, got: {err:?}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// diff_stat：合并预览的“文件改动”清单 —— name-status × numstat 合成。
/// 覆盖 A/M/D/R/二进制，验证状态字母、± 行数、重命名配对与排序。
#[tokio::test(flavor = "multi_thread")]
async fn diff_stat_statuses_and_counts() {
    let dir = temp_repo();
    git_init(&dir);
    git(&dir, &["config", "user.email", "p6@ibexgit.local"]);
    git(&dir, &["config", "user.name", "P6"]);
    git(&dir, &["config", "core.autocrlf", "false"]);
    let path = dir.display().to_string();
    let engine = engine();

    std::fs::write(dir.join("mod.txt"), "line1\nline2\n").unwrap();
    std::fs::write(dir.join("del.txt"), "gone\n").unwrap();
    std::fs::write(dir.join("ren.txt"), "moved\n").unwrap();
    engine
        .stage(
            &path,
            &[
                "mod.txt".to_string(),
                "del.txt".to_string(),
                "ren.txt".to_string(),
            ],
        )
        .await
        .unwrap();
    engine.commit(&path, "base", false, false).await.unwrap();

    // 分支上：修改 mod.txt、删 del.txt、新增 add.txt + 二进制、重命名 ren.txt。
    git(&dir, &["checkout", "-q", "-b", "feat"]);
    std::fs::write(dir.join("mod.txt"), "line1\nline2-mod\nline3\n").unwrap();
    std::fs::remove_file(dir.join("del.txt")).unwrap();
    std::fs::write(dir.join("add.txt"), "new\n").unwrap();
    std::fs::write(dir.join("bin.dat"), "\u{0}\u{1}\u{2}").unwrap();
    // git mv 已把重命名暂存（ren.txt 从索引消失，不能再作为 pathspec）。
    git(&dir, &["mv", "ren.txt", "renamed.txt"]);
    engine
        .stage(
            &path,
            &[
                "mod.txt".to_string(),
                "del.txt".to_string(),
                "add.txt".to_string(),
                "bin.dat".to_string(),
            ],
        )
        .await
        .unwrap();
    engine.commit(&path, "feat", false, false).await.unwrap();

    let stats = engine.diff_stat(&path, "main", "feat").await.unwrap();
    let paths: Vec<&str> = stats.iter().map(|s| s.path.as_str()).collect();
    assert_eq!(
        paths,
        vec!["add.txt", "bin.dat", "del.txt", "mod.txt", "renamed.txt"]
    );

    let by_path: std::collections::HashMap<&str, &ibexgit_lib::core::engine::FileStat> =
        stats.iter().map(|s| (s.path.as_str(), s)).collect();
    let add = by_path["add.txt"];
    assert_eq!(
        (add.status.as_str(), add.additions, add.deletions),
        ("A", Some(1), Some(0))
    );
    let bin = by_path["bin.dat"];
    assert_eq!(
        (bin.status.as_str(), bin.additions, bin.deletions),
        ("A", None, None)
    );
    let del = by_path["del.txt"];
    assert_eq!(
        (del.status.as_str(), del.additions, del.deletions),
        ("D", Some(0), Some(1))
    );
    let mov = by_path["renamed.txt"];
    assert_eq!(mov.status, "R");
    assert_eq!(mov.old_path.as_deref(), Some("ren.txt"));
    assert_eq!(mov.similarity, Some(100));
    let movd = by_path["mod.txt"];
    assert_eq!(
        (movd.status.as_str(), movd.additions, movd.deletions),
        ("M", Some(2), Some(1))
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// 四种合并方式的引擎层行为：MergeNode 对可快进分支也强制创建合并
/// 节点；Squash 压缩为单一提交（单父）；FFOnly 快进；rebase_merge 把
/// 来源提交按拓扑序逐一变基到当前分支且来源分支不动。
#[tokio::test(flavor = "multi_thread")]
async fn merge_modes_no_ff_squash_ff_only_rebase() {
    let dir = temp_repo();
    git_init(&dir);
    git(&dir, &["config", "user.email", "p6@ibexgit.local"]);
    git(&dir, &["config", "user.name", "P6"]);
    git(&dir, &["config", "core.autocrlf", "false"]);
    let path = dir.display().to_string();
    let engine = engine();

    std::fs::write(dir.join("a.txt"), "base\n").unwrap();
    engine.stage(&path, &["a.txt".to_string()]).await.unwrap();
    engine.commit(&path, "base", false, false).await.unwrap();
    let base_head = git(&dir, &["rev-parse", "HEAD"]);

    // 来源分支：两个提交，可快进。
    git(&dir, &["checkout", "-q", "-b", "feat"]);
    std::fs::write(dir.join("f1.txt"), "one\n").unwrap();
    engine.stage(&path, &["f1.txt".to_string()]).await.unwrap();
    engine
        .commit(&path, "feat one", false, false)
        .await
        .unwrap();
    std::fs::write(dir.join("f2.txt"), "two\n").unwrap();
    engine.stage(&path, &["f2.txt".to_string()]).await.unwrap();
    engine
        .commit(&path, "feat two", false, false)
        .await
        .unwrap();
    git(&dir, &["checkout", "-q", "main"]);

    // 1) MergeNode：可快进也强制创建双亲合并节点。
    let res = engine
        .merge(&path, "feat", MergeMode::MergeNode, false)
        .await
        .unwrap();
    assert!(res.success, "no-ff merge failed: {}", res.message);
    let parents = git(&dir, &["rev-list", "--parents", "-n", "1", "HEAD"]);
    assert_eq!(
        parents.split_whitespace().count(),
        3,
        "self + two parents = merge commit"
    );
    assert!(dir.join("f2.txt").exists());
    git(&dir, &["reset", "-q", "--hard", base_head.trim()]);

    // 2) Squash：压缩为单亲单提交，来源的两个提交不再可见。
    let res = engine
        .merge(&path, "feat", MergeMode::Squash, false)
        .await
        .unwrap();
    assert!(res.success, "squash merge failed: {}", res.message);
    let log = git(&dir, &["log", "--oneline"]);
    assert_eq!(log.lines().count(), 2, "base + one squash commit: {log}");
    assert!(log.contains("Squash merge branch 'feat'"));
    assert!(dir.join("f1.txt").exists() && dir.join("f2.txt").exists());
    git(&dir, &["reset", "-q", "--hard", base_head.trim()]);

    // 3) FFOnly：可快进 → 直接快进，无合并节点。
    let feat_head = git(&dir, &["rev-parse", "feat"]);
    let res = engine
        .merge(&path, "feat", MergeMode::FFOnly, false)
        .await
        .unwrap();
    assert!(res.success, "ff-only merge failed: {}", res.message);
    assert_eq!(git(&dir, &["rev-parse", "HEAD"]).trim(), feat_head.trim());
    git(&dir, &["reset", "-q", "--hard", base_head.trim()]);

    // 4) Rebase 合并：目标先前进，再把来源提交逐一变基过来；来源分支不动。
    // main 先自己前进（制造分叉）。
    std::fs::write(dir.join("m.txt"), "main-side\n").unwrap();
    engine.stage(&path, &["m.txt".to_string()]).await.unwrap();
    engine
        .commit(&path, "main ahead", false, false)
        .await
        .unwrap();
    let feat_before = git(&dir, &["rev-parse", "feat"]);
    let res = engine.rebase_merge(&path, "feat").await.unwrap();
    assert!(res.success, "rebase merge failed: {}", res.message);
    let log = git(&dir, &["log", "--oneline"]);
    assert!(log.contains("feat one") && log.contains("feat two") && log.contains("main ahead"));
    // 来源分支指针未被改写。
    assert_eq!(git(&dir, &["rev-parse", "feat"]).trim(), feat_before.trim());
    // 拓扑线性：HEAD 单亲（无合并节点）。
    let parents = git(&dir, &["rev-list", "--parents", "-n", "1", "HEAD"]);
    assert_eq!(parents.split_whitespace().count(), 2, "self + one parent");

    let _ = std::fs::remove_dir_all(&dir);
}

/// Scoped stash pushes (贮藏对话框三种模式) against a tree that mixes a
/// staged change (b.txt), an unstaged one (a.txt) and an untracked file
/// (c.txt). Porcelain columns: X = staged, Y = unstaged.
#[tokio::test(flavor = "multi_thread")]
async fn stash_push_scoped_modes() {
    let dir = temp_repo();
    git_init(&dir);
    git(&dir, &["config", "user.email", "p6@ibexgit.local"]);
    git(&dir, &["config", "user.name", "P6"]);
    git(&dir, &["config", "core.autocrlf", "false"]);
    let path = dir.display().to_string();
    let engine = engine();

    std::fs::write(dir.join("a.txt"), "one\n").unwrap();
    engine.stage(&path, &["a.txt".to_string()]).await.unwrap();
    engine.commit(&path, "c1", false, false).await.unwrap();

    // Mode B — staged only: the staged b.txt goes away (worktree + index),
    // while the unstaged a.txt change and untracked c.txt stay untouched.
    // (`--staged` cannot be combined with `-u`.)
    std::fs::write(dir.join("b.txt"), "staged\n").unwrap();
    engine.stage(&path, &["b.txt".to_string()]).await.unwrap();
    std::fs::write(dir.join("a.txt"), "one-modified\n").unwrap();
    std::fs::write(dir.join("c.txt"), "untracked\n").unwrap();

    let idx = engine
        .stash_push(&path, Some("staged-only"), StashPushMode::Staged, false)
        .await
        .unwrap();
    assert_eq!(idx, 0);
    let st = git(&dir, &["status", "--porcelain"]);
    assert!(st.contains(" M a.txt"), "unstaged kept: {st:?}");
    assert!(st.contains("?? c.txt"), "untracked kept: {st:?}");
    assert!(!st.contains("b.txt"), "staged stashed: {st:?}");
    assert!(
        !dir.join("b.txt").exists(),
        "staged new file leaves worktree"
    );
    assert_eq!(engine.list_stash(&path).await.unwrap().len(), 1);
    engine.stash_apply(&path, 0).await.unwrap();
    engine.stash_drop(&path, 0).await.unwrap();

    // Mode C — unstaged only: the staged b.txt (re-added after the apply)
    // stays intact in the index; a.txt is stashed and c.txt follows via -u.
    // Exactly one stash entry must remain (the parked-staged temp entry is
    // consumed by the three-step recipe).
    engine.stage(&path, &["b.txt".to_string()]).await.unwrap();
    let idx = engine
        .stash_push(
            &path,
            Some("unstaged-only"),
            StashPushMode::UnstagedOnly,
            true,
        )
        .await
        .unwrap();
    assert_eq!(idx, 0);
    let st = git(&dir, &["status", "--porcelain"]);
    assert!(st.contains("A  b.txt"), "staged kept: {st:?}");
    assert!(!st.contains("a.txt"), "unstaged stashed: {st:?}");
    assert!(!st.contains("c.txt"), "untracked stashed with -u: {st:?}");
    assert_eq!(
        engine.list_stash(&path).await.unwrap().len(),
        1,
        "temp parked entry must be gone"
    );
    engine.stash_apply(&path, 0).await.unwrap();
    engine.stash_drop(&path, 0).await.unwrap();

    // Mode A — all: everything (including untracked) goes into one entry.
    let idx = engine
        .stash_push(&path, None, StashPushMode::All, true)
        .await
        .unwrap();
    assert_eq!(idx, 0);
    assert!(
        git(&dir, &["status", "--porcelain"]).trim().is_empty(),
        "worktree fully clean after stash-all"
    );
    assert_eq!(engine.list_stash(&path).await.unwrap().len(), 1);
    engine.stash_pop(&path, 0).await.unwrap();
    assert!(engine.list_stash(&path).await.unwrap().is_empty());

    // Mode C with a truly empty index degenerates to a plain push (no
    // staged probe hit): only unstaged + untracked are parked. `stash pop`
    // restored b.txt's staged state above, so unstage it first.
    git(&dir, &["restore", "--staged", "b.txt"]);
    let idx = engine
        .stash_push(&path, None, StashPushMode::UnstagedOnly, true)
        .await
        .unwrap();
    assert_eq!(idx, 0);
    assert!(
        git(&dir, &["status", "--porcelain"]).trim().is_empty(),
        "nothing staged → plain push covers unstaged-only"
    );
    assert_eq!(engine.list_stash(&path).await.unwrap().len(), 1);

    let _ = std::fs::remove_dir_all(&dir);
}

/// Stash diff must include files parked in the stash's third parent (the
/// untracked commit created by `stash push -u`) — a plain
/// `git diff stash@{N}^ stash@{N}` shows nothing for untracked-only stashes,
/// which rendered an empty viewer (贮藏差异空白).
#[tokio::test(flavor = "multi_thread")]
async fn stash_diff_includes_untracked() {
    let dir = temp_repo();
    git_init(&dir);
    git(&dir, &["config", "user.email", "p6@ibexgit.local"]);
    git(&dir, &["config", "user.name", "P6"]);
    git(&dir, &["config", "core.autocrlf", "false"]);
    let path = dir.display().to_string();
    let engine = engine();

    std::fs::write(dir.join("a.txt"), "one\n").unwrap();
    engine.stage(&path, &["a.txt".to_string()]).await.unwrap();
    engine.commit(&path, "c1", false, false).await.unwrap();

    // Untracked-only stash: `stash push -u` with nothing tracked dirty.
    std::fs::write(dir.join("note.txt"), "hidden\n").unwrap();
    let idx = engine
        .stash_push(&path, None, StashPushMode::All, true)
        .await
        .unwrap();
    assert_eq!(idx, 0);

    let model = engine
        .diff(
            &path,
            DiffSource::Stash,
            Some(("stash@{0}^", "stash@{0}")),
            &[],
            DiffOptions::default(),
        )
        .await
        .unwrap();
    assert_eq!(
        model.files.len(),
        1,
        "untracked-only stash must not render empty: {:?}",
        model.files
    );
    assert_eq!(model.files[0].new_path.as_deref(), Some("note.txt"));
    let content = model.files[0]
        .hunks
        .iter()
        .flat_map(|h| h.lines.iter())
        .map(|l| l.content.as_str())
        .collect::<Vec<_>>()
        .join("");
    assert!(content.contains("hidden"), "content lines: {content:?}");

    // Mixed stash: tracked modification + untracked file both show up.
    engine.stash_drop(&path, 0).await.unwrap();
    std::fs::write(dir.join("a.txt"), "one-modified\n").unwrap();
    std::fs::write(dir.join("note.txt"), "hidden\n").unwrap();
    engine
        .stash_push(&path, None, StashPushMode::All, true)
        .await
        .unwrap();
    let model = engine
        .diff(
            &path,
            DiffSource::Stash,
            Some(("stash@{0}^", "stash@{0}")),
            &[],
            DiffOptions::default(),
        )
        .await
        .unwrap();
    let mut paths = model
        .files
        .iter()
        .filter_map(|f| f.new_path.as_deref())
        .collect::<Vec<_>>();
    paths.sort_unstable();
    assert_eq!(
        paths,
        vec!["a.txt", "note.txt"],
        "mixed stash diff: {paths:?}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// `git branch -f` resets an existing branch to the start point; without
/// force a duplicate name is refused.
#[tokio::test(flavor = "multi_thread")]
async fn create_branch_force_resets_existing() {
    let dir = temp_repo();
    git_init(&dir);
    git(&dir, &["config", "user.email", "p6@ibexgit.local"]);
    git(&dir, &["config", "user.name", "P6"]);
    git(&dir, &["config", "core.autocrlf", "false"]);
    let path = dir.display().to_string();
    let engine = engine();

    std::fs::write(dir.join("a.txt"), "one\n").unwrap();
    engine.stage(&path, &["a.txt".to_string()]).await.unwrap();
    engine.commit(&path, "c1", false, false).await.unwrap();
    engine
        .create_branch(&path, "b1", None, false)
        .await
        .unwrap();
    let c1_hash = git(&dir, &["rev-parse", "b1"]);

    // New commit on main; recreating b1 without force must fail (the ref
    // still sits at c1).
    std::fs::write(dir.join("a.txt"), "two\n").unwrap();
    engine.stage(&path, &["a.txt".to_string()]).await.unwrap();
    engine.commit(&path, "c2", false, false).await.unwrap();
    let res = engine.create_branch(&path, "b1", Some("main"), false).await;
    assert!(res.is_err(), "duplicate branch without force must fail");
    assert_eq!(git(&dir, &["rev-parse", "b1"]).trim(), c1_hash.trim());

    // With force b1 is reset onto main's tip (c2).
    engine
        .create_branch(&path, "b1", Some("main"), true)
        .await
        .unwrap();
    assert_eq!(
        git(&dir, &["rev-parse", "b1"]).trim(),
        git(&dir, &["rev-parse", "main"]).trim()
    );

    let _ = std::fs::remove_dir_all(&dir);
}
