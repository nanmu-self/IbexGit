//! 仓库命令日志（诊断）：本仓最近跑过的 git 子进程。
//!
//! 数据源是 `core::oplog::OpLog` 的进程内环形缓冲（按 `RepoId` 分桶），
//! 不是 `{appData}/logs` 里的文件日志——后者是全应用交错的，且命令行那行
//! 只在 `debug` 级出现（release 默认 `info`），归档也没法按仓库切。详见
//! `core/oplog.rs` 模块头。
//!
//! 只读展示 + 清空；不提供"重新执行"之类的能力，避免把诊断面板做成
//! 第二条 git 入口（ADR-001 仍由 `GitEngine` 独占）。

use crate::core::error::AppError;
use crate::core::oplog::{OpLog, OpLogEntry};
use crate::core::repo::RepoId;
use std::sync::Arc;
use tauri::State;

/// 该仓库最近 [`crate::core::oplog::OP_LOG_CAP`] 条命令，最新在前。
#[tauri::command]
#[specta::specta]

pub fn op_log_list(id: RepoId, ops: State<'_, Arc<OpLog>>) -> Result<Vec<OpLogEntry>, AppError> {
    Ok(ops.list(id))
}

/// 清空该仓库的命令日志（保留空桶：面板从"此刻"重新累积）。
#[tauri::command]
#[specta::specta]

pub fn op_log_clear(id: RepoId, ops: State<'_, Arc<OpLog>>) -> Result<(), AppError> {
    ops.clear(id);
    Ok(())
}
