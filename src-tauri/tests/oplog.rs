//! 命令日志（诊断面板）的端到端守卫。
//!
//! 盯的是设计里唯一的**隐式契约**：runner 从 `-C <path>` 反推 `RepoId`
//! （与 `RepoManager` 同一 FNV 算法），所以一条真实命令必须落进正确的桶，
//! 且面板看到的命令行里不再有 `-C <repo>`。哪天引擎改成 `current_dir`、
//! 或调整了全局选项顺序，这里会立刻变红 —— 而不是等到用户打开面板发现
//! 「空空如也」才发现。

use ibexgit_lib::core::engine::{CliEngine, GitEngine};
use ibexgit_lib::core::oplog::OpLog;
use ibexgit_lib::core::repo::RepoId;
use ibexgit_lib::core::runner::GitProcessRunner;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

/// 临时仓库目录（pid + 纳秒 + 计数器：并行测试不撞名）。
fn temp_repo(tag: &str) -> PathBuf {
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "ibexgit-oplog-{tag}-{}-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
        N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn git(dir: &Path, args: &[&str]) {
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
}

fn engine_with_log(log: &Arc<OpLog>) -> CliEngine {
    CliEngine::new(GitProcessRunner::new(60).with_op_log(log.clone()), "git")
}

#[tokio::test(flavor = "multi_thread")]
async fn engine_calls_land_in_the_repo_bucket_without_the_dash_c_prefix() {
    let dir = temp_repo("bucket");
    git(&dir, &["init", "-q", "-b", "main"]);
    git(&dir, &["config", "user.email", "oplog@ibexgit.local"]);
    git(&dir, &["config", "user.name", "OpLog"]);
    std::fs::write(dir.join("a.txt"), "hello\n").unwrap();

    let log = Arc::new(OpLog::new());
    let engine = engine_with_log(&log);
    let path = dir.display().to_string();
    // 与 RepoManager::open 同一个算法：路径 → id。
    let id = RepoId::new(&dir);

    engine.status(&path).await.expect("status");
    engine
        .stage(&path, &["a.txt".to_string()])
        .await
        .expect("stage");

    let entries = log.list(id);
    assert!(
        entries.len() >= 2,
        "status + stage must be recorded, got {entries:?}"
    );
    // 最新在前：stage（`git add`）是最后一条。
    assert!(
        entries[0].command.contains("add"),
        "newest entry must be the stage command, got {:?}",
        entries[0].command
    );
    // 两条都被记下来（面板要回答"这个仓库到底跑了什么"，读取也算）。
    assert!(
        entries.iter().any(|e| e.command.contains("status")),
        "status read must be recorded too, got {entries:?}"
    );
    // `-C <repo>` 已被剥掉（面板按仓库展示，路径是噪音；且带空格路径
    // 一旦残留会读成 `-C "/tmp/a b"`，正是最该消失的那段）。
    for e in &entries {
        assert!(
            !e.command.contains("-C"),
            "-C prefix must be stripped, got {:?}",
            e.command
        );
        assert!(e.at_ms > 0.0);
        assert!(e.duration_ms > 0.0);
    }

    // 桶是按 RepoId 分的：别的路径必须看不到这些记录。
    assert!(log
        .list(RepoId::new(Path::new("/tmp/ibexgit-elsewhere")))
        .is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn failed_command_records_exit_code_and_stderr() {
    let dir = temp_repo("fail");
    git(&dir, &["init", "-q", "-b", "main"]);
    git(&dir, &["config", "user.email", "oplog@ibexgit.local"]);
    git(&dir, &["config", "user.name", "OpLog"]);

    let log = Arc::new(OpLog::new());
    let engine = engine_with_log(&log);
    let path = dir.display().to_string();
    let id = RepoId::new(&dir);

    // 切到不存在的分支：git 非零退出，stderr 里有原因。
    engine
        .checkout_branch(&path, "no-such-branch")
        .await
        .expect_err("checkout of a missing branch must fail");

    let entries = log.list(id);
    let failed = entries
        .iter()
        .find(|e| e.command.starts_with("checkout"))
        .unwrap_or_else(|| panic!("checkout must be recorded, got {entries:?}"));
    assert_eq!(failed.exit, Some(1));
    assert!(
        !failed.stderr.is_empty(),
        "stderr tail must be kept for failures"
    );
}
