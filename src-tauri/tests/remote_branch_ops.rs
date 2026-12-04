//! Integration tests for the remote-branch extras: delete on the remote,
//! branch descriptions, linked worktrees, `git archive` and interactive
//! rebase. Everything runs against a local bare repository, so no network.

use ibexgit_lib::core::engine::{CliEngine, GitEngine, RebaseTodoItem};
use ibexgit_lib::core::runner::GitProcessRunner;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

fn temp_dir(tag: &str) -> PathBuf {
    use std::sync::atomic::Ordering;
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "ibexgit-rb-{tag}-{}-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn git(dir: &Path, args: &[&str]) -> String {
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

fn engine() -> Arc<dyn GitEngine> {
    Arc::new(CliEngine::new(GitProcessRunner::new(60), "git"))
}

/// A repo with one commit plus a local bare `origin` holding `main`.
fn repo_with_remote() -> (PathBuf, PathBuf, Arc<dyn GitEngine>) {
    let root = temp_dir("repo");
    let bare = root.join("remote.git");
    std::fs::create_dir_all(&bare).unwrap();
    git(&bare, &["init", "-q", "--bare", "-b", "main"]);

    let repo = root.join("work");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.email", "rb@ibexgit.local"]);
    git(&repo, &["config", "user.name", "RB"]);
    git(&repo, &["config", "core.autocrlf", "false"]);
    std::fs::write(repo.join("a.txt"), "one\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "c1"]);
    git(
        &repo,
        &["remote", "add", "origin", &bare.display().to_string()],
    );
    git(&repo, &["push", "-q", "origin", "main"]);
    (repo, bare, engine())
}

#[tokio::test(flavor = "multi_thread")]
async fn delete_remote_branch_drops_remote_and_tracking_ref() {
    let (repo, bare, engine) = repo_with_remote();
    let path = repo.display().to_string();

    git(&repo, &["branch", "gone"]);
    git(&repo, &["push", "-q", "origin", "gone"]);
    assert!(git(&bare, &["branch"]).contains("gone"));

    engine
        .delete_remote_branch(&path, "origin", "gone")
        .await
        .unwrap();

    // Gone on the server…
    assert!(!git(&bare, &["branch"]).contains("gone"));
    // …and the local remote-tracking ref went with it.
    assert!(!git(&repo, &["branch", "-r"]).contains("origin/gone"));
    // The local branch itself is untouched (deleting it is a separate action).
    assert!(git(&repo, &["branch"]).contains("gone"));

    let _ = std::fs::remove_dir_all(repo.parent().unwrap());
}

#[tokio::test(flavor = "multi_thread")]
async fn branch_description_roundtrip_including_slash_names() {
    let (repo, _bare, engine) = repo_with_remote();
    let path = repo.display().to_string();

    // Unset key → None, not an error.
    assert_eq!(
        engine.branch_description(&path, "main").await.unwrap(),
        None
    );

    engine
        .set_branch_description(&path, "main", Some("主线说明"))
        .await
        .unwrap();
    assert_eq!(
        engine.branch_description(&path, "main").await.unwrap(),
        Some("主线说明".to_string())
    );

    // Remote-tracking names contain `/`, which the generic config setter
    // rejects — the dedicated path must handle them.
    engine
        .set_branch_description(&path, "origin/main", Some("远端主线"))
        .await
        .unwrap();
    assert_eq!(
        engine
            .branch_description(&path, "origin/main")
            .await
            .unwrap(),
        Some("远端主线".to_string())
    );

    // None clears; clearing an already-empty key stays a no-op.
    engine
        .set_branch_description(&path, "main", None)
        .await
        .unwrap();
    assert_eq!(
        engine.branch_description(&path, "main").await.unwrap(),
        None
    );
    engine
        .set_branch_description(&path, "main", None)
        .await
        .unwrap();

    let _ = std::fs::remove_dir_all(repo.parent().unwrap());
}

#[tokio::test(flavor = "multi_thread")]
async fn worktree_add_tracks_remote_branch_then_reuses_existing_branch() {
    let (repo, _bare, engine) = repo_with_remote();
    let path = repo.display().to_string();
    let root = repo.parent().unwrap().to_path_buf();

    git(&repo, &["branch", "feat"]);
    git(&repo, &["push", "-q", "origin", "feat"]);

    // No local `feat` yet → a tracking branch is created (not detached HEAD).
    git(&repo, &["branch", "-D", "feat"]);
    let wt1 = root.join("wt1");
    engine
        .add_worktree(&path, &wt1.display().to_string(), "origin/feat")
        .await
        .unwrap();
    assert_eq!(
        git(&wt1, &["rev-parse", "--abbrev-ref", "HEAD"]).trim(),
        "feat"
    );
    assert_eq!(
        git(
            &wt1,
            &["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{u}"]
        )
        .trim(),
        "origin/feat"
    );

    // Local `feat` exists now and is busy in wt1 → git refuses the second
    // worktree, which is the correct outcome (one branch, one worktree).
    let wt2 = root.join("wt2");
    let busy = engine
        .add_worktree(&path, &wt2.display().to_string(), "origin/feat")
        .await;
    assert!(busy.is_err(), "a checked-out branch cannot be reused");

    // Reuse path: free the branch, then a second worktree checks it out.
    git(
        &repo,
        &["worktree", "remove", "--force", &wt1.display().to_string()],
    );
    engine
        .add_worktree(&path, &wt2.display().to_string(), "origin/feat")
        .await
        .unwrap();
    assert_eq!(
        git(&wt2, &["rev-parse", "--abbrev-ref", "HEAD"]).trim(),
        "feat"
    );

    let _ = std::fs::remove_dir_all(root);
}

#[tokio::test(flavor = "multi_thread")]
async fn archive_writes_a_zip_of_the_rev() {
    let (repo, _bare, engine) = repo_with_remote();
    let path = repo.display().to_string();
    let out = repo.parent().unwrap().join("snap.zip");

    engine
        .archive(&path, "main", &out.display().to_string())
        .await
        .unwrap();

    let bytes = std::fs::read(&out).unwrap();
    assert!(bytes.len() > 4, "zip should not be empty");
    // Local file header magic "PK\x03\x04".
    assert_eq!(&bytes[..4], b"PK\x03\x04");

    let _ = std::fs::remove_dir_all(repo.parent().unwrap());
}

#[tokio::test(flavor = "multi_thread")]
async fn interactive_rebase_applies_pick_squash_drop() {
    let (repo, _bare, engine) = repo_with_remote();
    let path = repo.display().to_string();

    for i in 2..=4 {
        std::fs::write(repo.join(format!("c{i}.txt")), format!("{i}\n")).unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-q", "-m", &format!("c{i}")]);
    }
    let hashes = git(&repo, &["rev-list", "--reverse", "HEAD~3..HEAD"]);
    let hashes: Vec<&str> = hashes.lines().map(|l| l.trim()).collect();
    assert_eq!(hashes.len(), 3);

    // c2: pick, c3: squash into c2, c4: drop.
    let todo = vec![
        RebaseTodoItem {
            action: "pick".to_string(),
            hash: hashes[0].to_string(),
        },
        RebaseTodoItem {
            action: "squash".to_string(),
            hash: hashes[1].to_string(),
        },
        RebaseTodoItem {
            action: "drop".to_string(),
            hash: hashes[2].to_string(),
        },
    ];
    let state = engine
        .interactive_rebase(&path, "HEAD~3", &todo)
        .await
        .unwrap();
    assert_eq!(state.state, "finished");

    // One commit left above the base, carrying both messages, and c4's file
    // never reached the tree.
    let log = git(&repo, &["log", "--format=%B", "HEAD~1..HEAD"]);
    assert!(log.contains("c2") && log.contains("c3"), "log: {log}");
    assert_eq!(
        git(&repo, &["rev-list", "--count", "HEAD~1..HEAD"]).trim(),
        "1"
    );
    assert!(!repo.join("c4.txt").exists());

    // An action outside the whitelist is rejected before git runs.
    let bad = vec![RebaseTodoItem {
        action: "exec rm -rf /".to_string(),
        hash: hashes[0].to_string(),
    }];
    assert!(engine
        .interactive_rebase(&path, "HEAD~1", &bad)
        .await
        .is_err());

    // A hash carrying a newline must not be able to inject another todo line.
    let injected = vec![RebaseTodoItem {
        action: "pick".to_string(),
        hash: format!("{}\nexec rm -rf /", hashes[0]),
    }];
    assert!(engine
        .interactive_rebase(&path, "HEAD~1", &injected)
        .await
        .is_err());

    let _ = std::fs::remove_dir_all(repo.parent().unwrap());
}
