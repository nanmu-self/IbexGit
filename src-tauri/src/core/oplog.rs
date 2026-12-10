//! 本仓「最近 Git 命令」环形缓冲：仓库诊断面板（`op_log_list`）的数据源。
//!
//! **为什么不解析日志文件**：文件日志是全应用交错的，命令行那行又是
//! `debug` 级——release 默认 filter 是 `info`，用户不动设置就一条都看不到；
//! 即便调到 debug，也只能拿 `-C <path>` 去猜归属（它和子命令之间还可能夹着
//! `--no-optional-locks` 之类全局选项，路径带空格时又会被引号包住）。诊断面板问的是"这个仓库刚才
//! 到底跑了什么、为什么失败"，所以数据源放在进程内、按 `RepoId` 分桶、
//! 与日志级别无关，并随仓库关闭一起丢弃。
//!
//! **不落盘**：这是过程观测，不是真相源；`.git` 与工作区照旧是唯一真相源
//! （PLAN §4.3）。写文件既会引入磁盘 IO/轮转问题，也会让"用户报 bug 时
//! 从 AppData 里翻日志"重新变成必经步骤——而这个面板要消灭的就是那一步。

use crate::core::repo::RepoId;
use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;

/// 每个仓库保留的命令条数上限。一次用户动作（status + diff + 两三个子命令）
/// 大约产生个位数条目，300 条 ≈ 最近十几到几十次操作的窗口；单条最坏
/// ~1 KB，即每仓几百 KB 上限。
pub const OP_LOG_CAP: usize = 300;

/// 诊断面板展示的一条 git 子进程记录。
///
/// 时间/计数在线上用 f64：u64 超出 JS 安全整数且 specta 禁止导出，
/// 这里所有值都远小于 2^53（同 `recovery::RecoveryEntry` 的约定）。
#[derive(Debug, Clone, serde::Serialize, specta::Type)]
pub struct OpLogEntry {
    /// 全局单调递增序号（跨仓库），前端据此判断有无新条目。
    pub seq: f64,
    /// 记录时刻（Unix 毫秒）；前端按本地时区格式化。
    pub at_ms: f64,
    /// 脱敏后的命令行，已去掉 `-C <repo>` 前缀（面板本身属于某个仓库）。
    pub command: String,
    /// 退出码；`None` = 被取消 / 超时 / 无法启动。
    pub exit: Option<i32>,
    /// 进程总耗时（含创建）。
    pub duration_ms: f64,
    /// 其中"创建子进程"那部分（Windows 上是主要成本，见 runner）。
    pub spawn_ms: f64,
    /// stdout 字节数（只留数量，不留内容）。
    pub stdout_bytes: u32,
    /// stderr 压缩尾部（400 字符以内）。成功的命令也可能有内容
    /// （`Everything up-to-date` / `main -> main` 都写在 stderr）。
    pub stderr: String,
}

/// 一条待记录的观测。借自 runner 的 `RawResult`，避免成功路径多一次分配。
pub struct OpRecord<'a> {
    pub command: &'a str,
    pub exit: Option<i32>,
    pub duration_ms: u64,
    pub spawn_ms: u64,
    pub stdout_bytes: usize,
    pub stderr: &'a str,
}

#[derive(Debug, Default)]
struct Inner {
    seq: u64,
    repos: HashMap<RepoId, VecDeque<OpLogEntry>>,
}

#[derive(Debug, Default)]
pub struct OpLog {
    inner: Mutex<Inner>,
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

impl OpLog {
    pub fn new() -> Self {
        Self::default()
    }

    /// 记一条；超出 [`OP_LOG_CAP`] 丢最旧的。返回本条序号。
    ///
    /// 锁中毒按"日志比 panic 次要"处理：`OpLog` 只是诊断缓冲，任一条命令
    /// 都不该因为别的线程 panic 过而失败，所以这里恢复中毒锁而不是 unwrap。
    /// （调用点在 git 命令路径上，`unwrap` 会把日志问题升级成功能问题。）
    pub fn record(&self, repo: RepoId, rec: OpRecord<'_>) -> u64 {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.seq += 1;
        let seq = inner.seq;
        let bucket = inner.repos.entry(repo).or_default();
        bucket.push_back(OpLogEntry {
            seq: seq as f64,
            at_ms: now_ms() as f64,
            command: rec.command.to_owned(),
            exit: rec.exit,
            duration_ms: rec.duration_ms as f64,
            spawn_ms: rec.spawn_ms as f64,
            stdout_bytes: rec.stdout_bytes.min(u32::MAX as usize) as u32,
            stderr: rec.stderr.to_owned(),
        });
        while bucket.len() > OP_LOG_CAP {
            bucket.pop_front();
        }
        seq
    }

    /// 该仓库的记录，**最新在前**（面板直接渲染，无需再排序）。
    pub fn list(&self, repo: RepoId) -> Vec<OpLogEntry> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        match inner.repos.get(&repo) {
            Some(bucket) => bucket.iter().rev().cloned().collect(),
            None => Vec::new(),
        }
    }

    /// 清空但保留桶（"清空"按钮：用户想从现在开始看）。
    pub fn clear(&self, repo: RepoId) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(bucket) = inner.repos.get_mut(&repo) {
            bucket.clear();
        }
    }

    /// 整桶丢弃（仓库关闭）：避免长时间运行后为已关仓库留内存。
    pub fn forget(&self, repo: RepoId) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.repos.remove(&repo);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn id(tag: &str) -> RepoId {
        RepoId::new(Path::new(tag))
    }

    fn rec(command: &str) -> OpRecord<'_> {
        OpRecord {
            command,
            exit: Some(0),
            duration_ms: 12,
            spawn_ms: 8,
            stdout_bytes: 3,
            stderr: "",
        }
    }

    #[test]
    fn keeps_newest_first_and_caps_bucket() {
        let log = OpLog::new();
        let repo = id("/tmp/cap");
        for i in 0..(OP_LOG_CAP as u64 + 5) {
            log.record(repo, rec(&format!("cmd {i}")));
        }
        let list = log.list(repo);
        assert_eq!(list.len(), OP_LOG_CAP);
        // 最新在前。
        assert_eq!(list[0].seq, (OP_LOG_CAP + 5) as f64);
        assert_eq!(list[0].command, format!("cmd {}", OP_LOG_CAP + 4));
        // 最旧的 5 条被挤掉。
        assert_eq!(list.last().unwrap().seq, 6.0);
    }

    #[test]
    fn seq_is_monotonic_across_repos() {
        let log = OpLog::new();
        let a = id("/tmp/a");
        let b = id("/tmp/b");
        assert_eq!(log.record(a, rec("one")), 1);
        assert_eq!(log.record(b, rec("two")), 2);
        assert_eq!(log.record(a, rec("three")), 3);
        assert_eq!(
            log.list(a).iter().map(|e| e.seq).collect::<Vec<_>>(),
            [3.0, 1.0]
        );
    }

    #[test]
    fn repos_are_isolated_and_clear_keeps_the_bucket() {
        let log = OpLog::new();
        let a = id("/tmp/iso-a");
        let b = id("/tmp/iso-b");
        log.record(a, rec("a1"));
        log.record(b, rec("b1"));

        log.clear(a);
        assert!(log.list(a).is_empty());
        assert_eq!(log.list(b).len(), 1);

        // clear 只清内容，序号继续递增（前端靠 seq 比较新旧）。
        assert_eq!(log.record(a, rec("a2")), 3);
        assert_eq!(log.list(a).len(), 1);

        log.forget(b);
        assert!(log.list(b).is_empty());
        // forget 后再记录仍可用（重新打开同名仓库）。
        log.record(b, rec("b2"));
        assert_eq!(log.list(b).len(), 1);
    }

    #[test]
    fn unknown_repo_lists_empty() {
        assert!(OpLog::new().list(id("/tmp/never")).is_empty());
    }

    #[test]
    fn records_failure_shape() {
        let log = OpLog::new();
        let repo = id("/tmp/fail");
        log.record(
            repo,
            OpRecord {
                command: "push origin main",
                exit: None,
                duration_ms: 30_000,
                spawn_ms: 0,
                stdout_bytes: 0,
                stderr: "timed out",
            },
        );
        let e = &log.list(repo)[0];
        assert_eq!(e.exit, None);
        assert_eq!(e.duration_ms, 30_000.0);
        assert_eq!(e.stderr, "timed out");
    }
}
