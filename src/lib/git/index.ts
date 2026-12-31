import { commands, type RepoId, type SshKeyGenerateRequest } from "./bindings";
import { t } from "$lib/i18n";
import type {
  AiConfigDto,
  AiPreview,
  AiReportRequest,
  CloneRequest,
  CredentialReply,
  GraphFilter,
  LineSelection,
  NetConfig,
  StashPushMode,
} from "./bindings";
import { addToast } from "$lib/stores/toast";
import type { AppError } from "$lib/stores/toast";
import { giterr } from "$lib/stores/giterr.svelte";
import type { RebaseTodoItem, RepoMeta, RepoUiState } from "./bindings";

// =====================
// Types — generated from Rust by tauri-specta (ADR-009). `cargo test`
// regenerates src/lib/git/bindings.ts; edit the Rust structs, not this file.
// =====================

export { commands };

export type {
  AiConfigDto,
  AiEvent,
  AiPreview,
  AiReportRequest,
  AppError,
  BackupRef,
  BlameCommit,
  BlameLine,
  BlameResult,
  BranchCompare,
  BranchInfo,
  CloneEvent,
  CloneRequest,
  CommitDetail,
  CommitFileStat,
  CommitInfo,
  CommitResult,
  CommitStatsDto,
  CommitTemplate,
  ConfigEntry,
  ConflictBlock,
  ConflictModel,
  ConflictSummary,
  ConflictType,
  ContributorStat,
  CredentialEntry,
  CredentialPrompt,
  CredentialReply,
  DiffFile,
  DiffHunk,
  DiffLine,
  DiffLineKind,
  DiffModel,
  DiffSource,
  FileCommit,
  FileContent,
  FileStat,
  FileStatus,
  GitignoreFile,
  GraphEdge,
  GraphFilter,
  GraphPage,
  GraphRow,
  GroupsFile,
  KnownHost,
  LineSelection,
  NetConfig,
  OperationKind,
  OperationState,
  OpLogEntry,
  PeriodStats,
  RebaseTodoItem,
  RecentRepo,
  RecoveryEntry,
  ReflogEntry,
  RemoteInfo,
  RepoConfigValue,
  RepoGroup,
  RepoId,
  RepoMeta,
  RepoUiState,
  ResetUndo,
  SelectedFile,
  StatBucket,
  SshKeyAlgorithm,
  SshKeyGenerateRequest,
  SshKeyInfo,
  StashEntry,
  StashPushMode,
  TagInfo,
  Task,
  TaskEvent,
  TaskStatus,
} from "./bindings";

/**
 * Error codes worth a modal dialog instead of a toast: they need a user
 * decision (e.g. dirty worktree → commit/stash), not just awareness.
 */
const DIALOG_CODES = new Set(["dirty_worktree"]);

/**
 * Unified error pipeline: tauri-specta commands reject with the serialized
 * `AppError` (serde `tag = "code"`); normalize it and surface a toast (or,
 * for dialog-worthy refusals, the friendly error dialog).
 */
export function normalizeError(raw: unknown): AppError {
  if (typeof raw === "string") {
    return { code: "internal", message: raw, detail: null };
  }
  const e = (raw ?? {}) as Record<string, unknown>;
  // 幂等守卫：wrap() 已经对一个-backend-错误 normalize 过并弹过 toast，
  // 调用方 catch 后再次 normalize 同一对象时会二次 humanize——规范化形状
  // 很少带 stderr/command，会退化成「git failed: ?」这条重复 toast，且让
  // 调用方拿不到原始 stderr 做匹配。已规范化的对象直接透传。
  // 判据必须包含 `detail` 自有键（normalizeError 的产物恒为 {code,message,detail}）：
  // Rust 侧 Parse / Internal / AiConfig / AiNetwork / AiAuth / AiRateLimit /
  // AiProvider 的**原始**形状就是 {code,message}（无 detail、无 stderr），只看
  // code+message 会把首次调用误判成「已规范化」，于是既不 humanize 也不弹
  // toast——AI 测试连接失败时完全没有报错信息就是这么来的。
  const alreadyNormalized =
    typeof e.code === "string" &&
    typeof e.message === "string" &&
    "detail" in e &&
    !("stderr" in e);
  if (alreadyNormalized) {
    return { code: e.code as string, message: e.message as string, detail: str(e.detail) };
  }
  const code = typeof e.code === "string" ? e.code : "internal";
  const message = humanize(code, e);
  // Structured variants carry their own raw output (stderr); avoid duplicating
  // it when the humanized message is already the stderr (git_command).
  const stderr = typeof e.stderr === "string" && e.stderr.length > 0 ? e.stderr : null;
  const detail =
    stderr && stderr !== message
      ? stderr
      : typeof e.detail === "string" && e.detail.length > 0
        ? e.detail
        : null;
  const appError: AppError = { code, message, detail };
  if (DIALOG_CODES.has(code)) {
    giterr.openFromError(appError, e);
  } else {
    addToast(appError);
  }
  return appError;
}

function humanize(code: string, e: Record<string, unknown>): string {
  switch (code) {
    case "io":
      return str(e.source) || "I/O error";
    case "git_command":
      return str(e.stderr) || `git failed: ${str(e.command) || "?"}`;
    case "dirty_worktree":
      return t("giterr.title");
    case "git_version_too_old":
      return `Git ${str(e.found)} is too old (need ${str(e.required)})`;
    case "invalid_repo":
      return `Not a git repository: ${str(e.path)}`;
    case "operation_cancelled":
      return "Operation cancelled";
    case "credential_cancelled":
      return "Credential prompt cancelled";
    case "diff_model_expired":
      return "Diff expired (repository changed) — please retry";
    case "ai_disabled":
      return t("ai.error.disabled");
    case "ai_config":
      return `${t("ai.error.config")}: ${str(e.message) ?? ""}`.trim();
    case "ai_network":
      return `${t("ai.error.network")} (${str(e.message) ?? ""})`;
    case "ai_auth":
      return `${t("ai.error.auth")} (${str(e.message) ?? ""})`;
    case "ai_rate_limit":
      return t("ai.error.rateLimit");
    case "ai_provider":
      return `${t("ai.error.provider")} (${str(e.message) ?? ""})`;
    case "parse":
      return str(e.message) || "Failed to parse git output";
    case "not_implemented":
      return `Not yet implemented: ${str(e.feature)}`;
    default:
      return str(e.message) || "Unknown error";
  }
}

function str(v: unknown): string | null {
  return typeof v === "string" && v.length > 0 ? v : null;
}

/**
 * Pure display formatting for a *stored* AppError (task center, history
 * views): unlike `normalizeError` this has no toast/dialog side effects.
 */
export function formatAppError(e: unknown): string {
  const rec = (e ?? {}) as Record<string, unknown>;
  const code = typeof rec.code === "string" ? rec.code : "internal";
  return humanize(code, rec);
}

async function wrap<T>(p: Promise<T>): Promise<T> {
  try {
    return await p;
  } catch (raw) {
    throw normalizeError(raw);
  }
}

// =====================
// Typed command API (wraps generated bindings with the toast pipeline)
// =====================

export const repo = {
  open: (path: string) => wrap(commands.repoOpen(path)),
  close: (id: RepoId) => wrap(commands.repoClose(id)),
  list: () => wrap(commands.repoList()),
};

export const git = {
  status: (id: RepoId) => wrap(commands.gitStatus(id)),
  stage: (id: RepoId, paths: string[]) => wrap(commands.gitStage(id, paths)),
  unstage: (id: RepoId, paths: string[]) =>
    wrap(commands.gitUnstage(id, paths)),
  /** Discard with a recovery snapshot; resolves to the snapshot id for undo. */
  discard: (id: RepoId, paths: string[], scope: "worktree" | "all" = "worktree") =>
    wrap(commands.gitDiscard(id, paths, scope)),
  commit: (id: RepoId, message: string, amend = false, noVerify = false) =>
    wrap(commands.gitCommit(id, message, amend, noVerify)),
  headMessage: (id: RepoId) => wrap(commands.gitHeadMessage(id)),
  ignorePaths: (id: RepoId, paths: string[]) =>
    wrap(commands.gitIgnorePaths(id, paths)),
  log: (id: RepoId, limit = 200, offset = 0, paths?: string[]) =>
    wrap(commands.gitLog(id, limit, offset, paths ?? null)),
  /** Commit statistics for a branch (stats dialog): one log, four bucket
   *  sets (all-time by month / this month by day / this week by day /
   *  today by hour) + per-email contributor counts. */
  commitStats: (id: RepoId, rev: string) => wrap(commands.gitCommitStats(id, rev)),
  diff: (
    id: RepoId,
    source: "worktree" | "staged" | "commit" | "stash",
    oldRev?: string,
    newRev?: string,
    paths?: string[],
    contextLines?: number,
    ignoreWhitespace?: boolean
  ) =>
    wrap(
      commands.gitDiff(
        id,
        source,
        oldRev ?? null,
        newRev ?? null,
        paths ?? null,
        contextLines ?? null,
        ignoreWhitespace ?? null
      )
    ),
  /** Per-file ± 行数 + 状态字母（合并预览的文件改动清单）。 */
  diffStat: (id: RepoId, oldRev: string, newRev: string) =>
    wrap(commands.gitDiffStat(id, oldRev, newRev)),
  /** Line-level stage (`git apply --cached`) against a cached DiffModel. */
  stageLines: (id: RepoId, modelId: number, path: string, selections: LineSelection[]) =>
    wrap(commands.gitStageLines(id, modelId, path, selections)),
  /** Line-level discard; resolves to the recovery snapshot id for undo. */
  discardLines: (id: RepoId, modelId: number, path: string, selections: LineSelection[]) =>
    wrap(commands.gitDiscardLines(id, modelId, path, selections)),
  /** Line-level unstage (`git apply --cached --reverse`). */
  unstageLines: (id: RepoId, modelId: number, path: string, selections: LineSelection[]) =>
    wrap(commands.gitUnstageLines(id, modelId, path, selections)),
  /** Content of one revision of a file (image diff); null data = too large. */
  fileContent: (id: RepoId, path: string, rev: string | null) =>
    wrap(commands.gitFileContent(id, path, rev)),

  // ---- file trace (P9 单文件历史 + Blame) ----
  /** Single-file history with rename following, newest first.
   *  `start` = last hash of the previous page (cursor pagination). */
  fileHistory: (id: RepoId, path: string, limit = 500, start?: string | null) =>
    wrap(commands.gitFileHistory(id, path, limit, start ?? null)),
  /** Blame the current worktree version of a path. */
  blame: (id: RepoId, path: string) => wrap(commands.gitBlame(id, path)),
  branches: (id: RepoId) => wrap(commands.gitBranches(id)),
  checkoutBranch: (id: RepoId, name: string) =>
    wrap(commands.gitCheckoutBranch(id, name)),
  /** Remote-tracking branches (origin/…), symbolic HEAD refs excluded. */
  remoteBranches: (id: RepoId) => wrap(commands.gitRemoteBranches(id)),
  /** Check out a remote-tracking branch as a (new or existing) local branch. */
  checkoutRemoteBranch: (id: RepoId, remote: string, branch: string) =>
    wrap(commands.gitCheckoutRemoteBranch(id, remote, branch)),
  /** force resets an existing ref (`git branch -f`); git refuses for HEAD. */
  createBranch: (id: RepoId, name: string, startPoint?: string, force = false) =>
    wrap(commands.gitCreateBranch(id, name, startPoint ?? null, force)),
  deleteBranch: (id: RepoId, name: string, force = false) =>
    wrap(commands.gitDeleteBranch(id, name, force)),
  renameBranch: (id: RepoId, oldName: string, newName: string) =>
    wrap(commands.gitRenameBranch(id, oldName, newName)),
  /** Set (or clear with null) the upstream tracking of a branch. */
  setUpstream: (id: RepoId, branch: string, upstream: string | null) =>
    wrap(commands.gitSetUpstream(id, branch, upstream)),
  /** Delete a branch on the remote (`git push <remote> --delete <branch>`). */
  deleteRemoteBranch: (id: RepoId, remote: string, branch: string) =>
    wrap(commands.gitDeleteRemoteBranch(id, remote, branch)),
  /** `branch.<name>.description`; null when the key is unset. */
  branchDescription: (id: RepoId, name: string) =>
    wrap(commands.gitBranchDescription(id, name)),
  /** Write (or clear with null) a branch description. */
  setBranchDescription: (id: RepoId, name: string, description: string | null) =>
    wrap(commands.gitSetBranchDescription(id, name, description)),
  /** Create a linked worktree at `path` checked out at `rev`. */
  worktreeAdd: (id: RepoId, path: string, rev: string) =>
    wrap(commands.gitWorktreeAdd(id, path, rev)),
  /** Write a zip snapshot of `rev` to `out` (`git archive`). */
  archive: (id: RepoId, rev: string, out: string) =>
    wrap(commands.gitArchive(id, rev, out)),
  /** Interactive rebase; `todo` is oldest-first. */
  interactiveRebase: (id: RepoId, upstream: string, todo: RebaseTodoItem[]) =>
    wrap(commands.gitInteractiveRebase(id, upstream, todo)),

  // ---- tags (P6) ----
  tags: (id: RepoId) => wrap(commands.gitTags(id)),
  createTag: (id: RepoId, name: string, message: string | null, target: string) =>
    wrap(commands.gitCreateTag(id, name, message, target)),
  deleteTag: (id: RepoId, name: string) => wrap(commands.gitDeleteTag(id, name)),

  // ---- stash (P6) ----
  stashList: (id: RepoId) => wrap(commands.gitStashList(id)),
  /** mode: "all" | "staged" | "unstaged_only" (defaults to all on the backend). */
  stashPush: (
    id: RepoId,
    message: string | null,
    mode?: StashPushMode | null,
    includeUntracked?: boolean | null
  ) => wrap(commands.gitStashPush(id, message, mode ?? null, includeUntracked ?? null)),
  stashApply: (id: RepoId, index: number) => wrap(commands.gitStashApply(id, index)),
  stashPop: (id: RepoId, index: number) => wrap(commands.gitStashPop(id, index)),
  stashDrop: (id: RepoId, index: number) => wrap(commands.gitStashDrop(id, index)),

  // ---- remotes (P6) ----
  remotes: (id: RepoId) => wrap(commands.gitRemotes(id)),
  addRemote: (id: RepoId, name: string, url: string) =>
    wrap(commands.gitAddRemote(id, name, url)),
  removeRemote: (id: RepoId, name: string) => wrap(commands.gitRemoveRemote(id, name)),
  setRemoteUrl: (id: RepoId, name: string, url: string, push = false) =>
    wrap(commands.gitSetRemoteUrl(id, name, url, push)),
  pruneRemote: (id: RepoId, name: string) => wrap(commands.gitPruneRemote(id, name)),

  // ---- network / history ops (P6) ----
  fetch: (id: RepoId, remote?: string | null) =>
    wrap(commands.gitFetch(id, remote ?? null)),
  /** mode: "merge" | "rebase" | "ff_only"; 对话框预检 merge_base 为 null 时传 allowUnrelatedHistories。 */
  pull: (
    id: RepoId,
    remote: string | null,
    branch: string | null,
    mode: string | null,
    allowUnrelatedHistories = false
  ) => wrap(commands.gitPull(id, remote, branch, mode, allowUnrelatedHistories)),
  push: (
    id: RepoId,
    remote: string,
    branch: string,
    forceWithLease = false,
    setUpstream = false,
    tags = false
  ) => wrap(commands.gitPush(id, remote, branch, forceWithLease, setUpstream, tags)),
  /** mode: 合并方式（merge_node/squash/rebase/ff_only）；allowUnrelatedHistories: merge_base 为 null 时必须（见 MergeRebaseDialog）。 */
  merge: (
    id: RepoId,
    target: string,
    mode: "merge_node" | "squash" | "rebase" | "ff_only" = "merge_node",
    allowUnrelatedHistories = false
  ) => wrap(commands.gitMerge(id, target, mode, allowUnrelatedHistories)),
  rebase: (id: RepoId, target: string) => wrap(commands.gitRebase(id, target)),

  // ---- reset with recovery + undo (P6) ----
  /** soft | mixed | hard; resolves to the undo anchors. */
  reset: (id: RepoId, mode: string, target: string) =>
    wrap(commands.gitReset(id, mode, target)),
  undoReset: (id: RepoId, backupRef: string, mode: string, snapshotId: string | null) =>
    wrap(commands.gitUndoReset(id, backupRef, mode, snapshotId)),

  // ---- clean (P6): preview → per-item confirm → delete ----
  cleanList: (id: RepoId) => wrap(commands.gitCleanList(id)),
  /** Resolves to the recovery snapshot id for undo. */
  clean: (id: RepoId, paths: string[]) => wrap(commands.gitClean(id, paths)),

  // ---- reflog browser (P6) ----
  reflog: (id: RepoId, refName?: string | null) =>
    wrap(commands.gitReflog(id, refName ?? null)),

  // ---- branch compare + previews (P6) ----
  branchCompare: (id: RepoId, left: string, right: string) =>
    wrap(commands.gitBranchCompare(id, left, right)),
  /** Commits in a rev range (e.g. "HEAD..origin/main"), newest first. */
  revList: (id: RepoId, range: string, limit = 200, offset = 0) =>
    wrap(commands.gitRevList(id, range, limit, offset)),

  // ---- backup refs (P6 孤儿备份清理) ----
  backupList: (id: RepoId) => wrap(commands.gitBackupList(id)),
  backupDelete: (id: RepoId, names: string[]) =>
    wrap(commands.gitBackupDelete(id, names)),

  // ---- history / commit graph (P5) ----
  /** First page of the laid-out commit graph (500 rows per batch). */
  graph: (id: RepoId, filter?: GraphFilter | null) =>
    wrap(commands.gitGraph(id, filter ?? null)),
  /** Next graph page; `start === 0` in the response means "replace list". */
  graphMore: (id: RepoId, filter?: GraphFilter | null) =>
    wrap(commands.gitGraphMore(id, filter ?? null)),
  /** Commit metadata + changed files. */
  commitDetail: (id: RepoId, hash: string) =>
    wrap(commands.gitCommitDetail(id, hash)),
  /** Cherry-pick commits onto HEAD, applied in list order (oldest first). */
  cherryPick: (id: RepoId, hashes: string[]) =>
    wrap(commands.gitCherryPick(id, hashes)),
  /** Revert commits (newest first), one inverse commit each. */
  revert: (id: RepoId, hashes: string[]) =>
    wrap(commands.gitRevert(id, hashes)),
  /** Squash the newest consecutive commits into one with `message`. */
  squash: (id: RepoId, hashes: string[], message: string) =>
    wrap(commands.gitSquash(id, hashes, message)),
  /** Restore file(s) from a revision into the worktree (snapshot-backed). */
  restoreFileVersion: (id: RepoId, rev: string, paths: string[]) =>
    wrap(commands.gitRestoreFileVersion(id, rev, paths)),

  // ---- conflicts & operation state (P8) ----
  /** All conflicted paths with lightweight classification. */
  conflictList: (id: RepoId) => wrap(commands.gitConflictList(id)),
  /** Full model for one conflicted path (editor input). */
  conflictModel: (id: RepoId, path: string) =>
    wrap(commands.gitConflictModel(id, path)),
  /** Write the resolved document back and stage the path. */
  resolveConflictText: (id: RepoId, path: string, text: string) =>
    wrap(commands.gitResolveConflictText(id, path, text)),
  /** Resolve by side: "ours" | "theirs" | "delete". */
  resolveConflictSide: (id: RepoId, path: string, action: "ours" | "theirs" | "delete") =>
    wrap(commands.gitResolveConflictSide(id, path, action)),
  /** In-progress operation (merge/rebase/cherry-pick/…), if any. */
  operationState: (id: RepoId) => wrap(commands.gitOperationState(id)),
  operationAbort: (id: RepoId) => wrap(commands.gitOperationAbort(id)),
  operationContinue: (id: RepoId) => wrap(commands.gitOperationContinue(id)),
  operationSkip: (id: RepoId) => wrap(commands.gitOperationSkip(id)),
  /** Open an external merge tool (git built-in name or custom command). */
  mergetool: (id: RepoId, path: string, tool?: string, cmd?: string) =>
    wrap(commands.gitMergetool(id, path, tool ?? null, cmd ?? null)),
};

/**
 * SHA-1 of git's empty tree — parent stand-in for root-commit diffs
 * (`git diff <empty-tree> <root>` equals the root commit's diff).
 */
export const EMPTY_TREE_SHA = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";

/**
 * DiscardRecovery (PLAN §4.7 轨道 A): snapshot list / restore / delete.
 * Restore triggers the normal watcher→refresh pipeline on completion.
 */
export const recovery = {
  list: (id: RepoId) => wrap(commands.recoveryList(id)),
  restore: (id: RepoId, snapshotId: string) =>
    wrap(commands.recoveryRestore(id, snapshotId)),
  remove: (id: RepoId, snapshotId: string) =>
    wrap(commands.recoveryDelete(id, snapshotId)),
};

/**
 * P7 网络/凭据：克隆（可取消 + 进度事件）、新建仓库、凭据管理、
 * host key 信任、代理与 SSH 配置。
 */
export const net = {
  /** 启动后台克隆任务，返回 taskId；进度经 onCloneEvent 事件推送。 */
  clone: (request: CloneRequest) => wrap(commands.gitClone(request)),
  cloneCancel: (taskId: number) => wrap(commands.cloneCancel(taskId)),
  /** 新建空仓库（可选 README / .gitignore 模板，不自动提交）。 */
  initRepo: (path: string, readme: boolean, gitignore: boolean) =>
    wrap(commands.repoInit(path, readme, gitignore)),

  // ---- 凭据管理（机密只存 OS keychain，索引不含明文） ----
  credentialList: () => wrap(commands.credentialList()),
  credentialDelete: (key: string) => wrap(commands.credentialDelete(key)),
  /** 回复凭据请求（三动作：submit / trust_host_key / cancel）。 */
  credentialRespond: (requestId: string, reply: CredentialReply) =>
    wrap(commands.credentialRespond(requestId, reply)),

  // ---- SSH host key 信任库 ----
  knownHostsList: () => wrap(commands.knownHostsList()),
  knownHostsRemove: (host: string) => wrap(commands.knownHostsRemove(host)),

  // ---- SSH 密钥管理（~/.ssh 列出/生成/删除，设置中心） ----
  sshKeyList: () => wrap(commands.sshKeyList()),
  sshKeyGenerate: (req: SshKeyGenerateRequest) => wrap(commands.sshKeyGenerate(req)),
  sshKeyDelete: (path: string) => wrap(commands.sshKeyDelete(path)),

  // ---- 代理 / SSH 配置（runner spawn 时统一注入） ----
  setNetConfig: (config: NetConfig) => wrap(commands.appSetNetConfig(config)),
};

/**
 * P12 任务中心：后台长任务的后台查询 / 取消 / 清理。生命周期数据经
 * `onTaskUpdated` 事件推送（TaskManager 为唯一真相源），命令只在挂载时
 * 拉一次初始列表。
 */
export const tasksApi = {
  list: () => wrap(commands.taskList()),
  cancel: (id: string) => wrap(commands.taskCancel(id)),
  clearFinished: () => wrap(commands.taskClearFinished()),
};

/**
 * P10 应用层：Git 配置查看器、常用项编辑、仓库级常用配置、提交模板、
 * git 路径探测、日志级别。
 */
export const app = {
  configGlobal: () => wrap(commands.gitConfigGlobal()),
  configLocal: (id: RepoId) => wrap(commands.gitConfigLocal(id)),
  /** Write/unset a user-level config key (`value === null` → unset). */
  configSetGlobal: (key: string, value: string | null) =>
    wrap(commands.gitConfigSetGlobal(key, value)),
  /** Common repo config keys with local + effective values（仓库设置）。 */
  repoConfigValues: (id: RepoId) => wrap(commands.gitRepoConfigValues(id)),
  /** Write/unset a repo-local config key (`value === null` → unset). */
  repoConfigSet: (id: RepoId, key: string, value: string | null) =>
    wrap(commands.gitRepoConfigSet(id, key, value)),
  gitignoreGlobal: () => wrap(commands.gitGitignoreGlobal()),
  /** Resolved `commit.template` (path + content), or null when unset. */
  commitTemplate: (id: RepoId) => wrap(commands.gitCommitTemplate(id)),
  /** Validate a user-configured git executable; resolves to its version. */
  checkGitPath: (path: string) => wrap(commands.appCheckGitPath(path)),
  setLogLevel: (level: string) => wrap(commands.appSetLogLevel(level)),
  /** Open the OS terminal at a directory (toolbar: open in terminal). */
  openTerminal: (path: string) => wrap(commands.appOpenTerminal(path)),
  /** Open the system file manager entering a directory (toolbar). */
  openFolder: (path: string) => wrap(commands.appOpenFolder(path)),
};

/**
 * 仓库命令诊断：本仓最近执行过的 git 子进程（菜单「仓库 → 命令日志」）。
 * 数据源是 Rust 侧进程内环形缓冲（core/oplog.rs，按 RepoId 分桶），
 * 不是 `{appData}/logs` 下的文件日志——那份是全应用交错且命令行只在
 * debug 级出现，没法按仓库切。详见 core/oplog.rs 模块头。
 */
export const oplog = {
  /** 最新在前。 */
  list: (id: RepoId) => wrap(commands.opLogList(id)),
  clear: (id: RepoId) => wrap(commands.opLogClear(id)),
};

/**
 * P11 AI 助手：配置（key 不出 Rust，只回 has_key）、发送前预览、
 * 生成任务（Task 化 + AiEvent 流式）、取消、导出。
 */
export const ai = {
  configGet: () => wrap(commands.aiConfigGet()),
  configSet: (config: AiConfigDto) => wrap(commands.aiConfigSet(config)),
  /** Key 只写不读；成功后前端只保留 has_key 状态。 */
  setKey: (key: string) => wrap(commands.aiSetKey(key)),
  deleteKey: () => wrap(commands.aiDeleteKey()),
  testConnection: () => wrap(commands.aiTestConnection()),
  previewCommitMessage: (id: RepoId) => wrap(commands.aiPreviewCommitMessage(id)),
  previewReport: (request: AiReportRequest) => wrap(commands.aiPreviewReport(request)),
  /** Resolves to a taskId; progress arrives via onAiEvent. */
  generateCommitMessage: (id: RepoId, language: string) =>
    wrap(commands.aiGenerateCommitMessage(id, language)),
  generateReport: (request: AiReportRequest) =>
    wrap(commands.aiGenerateReport(request)),
  cancel: (taskId: number) => wrap(commands.aiCancel(taskId)),
  exportMarkdown: (path: string, content: string) =>
    wrap(commands.aiExportMarkdown(path, content)),
};

/**
 * Workspace persistence (PLAN §4.4): recent repositories + per-repo UI
 * state under `{appData}/workspaces/`. Groups/stars (P3.5) live in the
 * same directory (`groups.json`) as the long-lived organizational layer.
 */
export const workspace = {
  recents: () => wrap(commands.workspaceRecents()),
  touchRecent: (path: string, name: string) =>
    wrap(commands.workspaceTouchRecent(path, name)),
  forgetRecent: (path: string) => wrap(commands.workspaceForgetRecent(path)),
  loadState: (repoPath: string) => wrap(commands.workspaceLoadState(repoPath)),
  saveState: (repoPath: string, state: RepoUiState) =>
    wrap(commands.workspaceSaveState(repoPath, state)),
  groups: () => wrap(commands.workspaceGroups()),
  upsertGroup: (id: string | null, name: string) =>
    wrap(commands.workspaceUpsertGroup(id, name)),
  deleteGroup: (id: string) => wrap(commands.workspaceDeleteGroup(id)),
  updateRepo: (path: string, meta: RepoMeta) =>
    wrap(commands.workspaceUpdateRepo(path, meta)),
};
