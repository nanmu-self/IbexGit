use crate::core::error::AppError;
use crate::core::oplog::{OpLog, OpRecord};
use crate::core::proctree::TreeChild;
use crate::core::repo::RepoId;
use std::io;
use std::path::Path;
use std::process;
use std::sync::Arc;
use std::time::{Duration, Instant};
use thiserror::Error;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;
use tokio::sync::watch;
use tokio::time::timeout;

/// 运行时可更新的 spawn 配置（P7）：凭据 helper 注入、代理、SSH。
/// 由 `app_set_net_config` 命令更新（前端设置），lib.rs 启动时注入凭据部分。
#[derive(Debug, Clone, Default)]
pub struct NetSpawnConfig {
    /// credential helper `-c` 参数对 + env 对（credential.rs::spawn_injection）。
    pub credential: Option<CredSpawnInjection>,
    /// inherit = 不设（默认）；none = 显式清除；custom = 设为用户值。
    pub proxy_mode: ProxyMode,
    pub proxy_url: Option<String>,
    /// 设置后 `GIT_SSH_COMMAND = "ssh -i <path> -o IdentitiesOnly=yes"`。
    pub ssh_key_path: Option<String>,
}

#[derive(Debug, Clone)]
pub struct CredSpawnInjection {
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
}

/// 网络命令的 per-call SSH 注入覆盖（引擎按仓库配置解析，见
/// `CliEngine` 的 run_ssh / resolve_ssh_override）：
/// - `Inherit`：跟随全局活动密钥（NetSpawnConfig.ssh_key_path，旧行为）；
/// - `Suppress`：不注入 `GIT_SSH_COMMAND` —— 仓库自管
///   （用户配了 `core.sshCommand`，或 `ibexgit.sshkey=""` 显式禁用）。
///   env 的优先级高于 config（实测），不抑制会把用户配置盖掉；
/// - `Command`：注入指定命令（仓库 `ibexgit.sshkey=<路径>`）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum SshOverride {
    #[default]
    Inherit,
    Suppress,
    Command(String),
}

/// 在 PATH 上解析 ssh 可执行文件的完整路径。
///
/// **为什么不直接写 `"ssh"`？**
/// Git for Windows 启动内部 msys `sh.exe` 时，会把它自己的 `/mingw64/bin`、
/// `/usr/bin` 强制插到 sh 的 PATH 最前面。测试 prepend 到 Rust 进程 PATH
/// 最前面的 shim 目录，到了 sh.exe 里反而排在 Git 自带目录后面——sh 自带
/// `ssh.exe` 永远先被命中。
///
/// 用 Rust 进程自己的 Windows 原生 PATH（shim 排在最前面）搜索完整路径，
/// 然后写进 `GIT_SSH_COMMAND`。git 用 sh -c 解析完整路径时直接命中，不
/// 依赖 sh.exe 内部的 PATH 搜索。
fn resolve_ssh_exe() -> Option<std::path::PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    let paths = std::env::split_paths(&path_var);
    for dir in paths {
        let candidates: &[&str] = if cfg!(windows) {
            &["ssh", "ssh.exe", "ssh.cmd"]
        } else {
            &["ssh"]
        };
        for name in candidates {
            let p = dir.join(name);
            if std::fs::metadata(&p).map(|m| m.is_file()).unwrap_or(false) {
                return Some(p);
            }
        }
    }
    None
}

/// 由私钥路径组装 `GIT_SSH_COMMAND`。双引号保护含空格路径（该变量由
/// shell 解析；Windows 路径的反斜杠在 sh 双引号内后接非特殊字符时原样
/// 保留）。路径含 `"` 或 `$` 的场景不受支持（Windows 文件名本就禁止
/// `"`；`$` 会展开——罕见，接受）。
///
/// `ssh_name` 允许调用方覆盖 ssh 可执行文件：传 `None` 时内部会在 PATH
/// 上解析完整路径（`resolve_ssh_exe`），适用于生产代码；传
/// `Some("ssh")` 之类的裸名称则直接使用，适合单元测试（避免依赖系统
/// 上实际安装了什么）。
pub fn ssh_command_for_key(key_path: &str) -> String {
    ssh_command_for_key_with(None, key_path)
}

pub fn ssh_command_for_key_with(ssh_name: Option<&str>, key_path: &str) -> String {
    let ssh = match ssh_name {
        Some(name) => name.to_string(),
        None => resolve_ssh_exe()
            .as_ref()
            .and_then(|p| p.to_str().map(|s| s.to_string()))
            .unwrap_or_else(|| "ssh".to_string()),
    };
    format!("\"{ssh}\" -i \"{key_path}\" -o IdentitiesOnly=yes")
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ProxyMode {
    #[default]
    Inherit,
    None,
    Custom,
}

impl ProxyMode {
    pub fn parse(s: &str) -> Self {
        match s {
            "none" => Self::None,
            "custom" => Self::Custom,
            _ => Self::Inherit,
        }
    }

    const PROXY_VARS: &'static [&'static str] = &[
        "http_proxy",
        "https_proxy",
        "all_proxy",
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
    ];
}

/// 线程共享、运行时可变的 spawn 配置（CliEngine 构造时传入）。
#[derive(Clone, Default)]
pub struct SharedNetConfig(Arc<std::sync::RwLock<NetSpawnConfig>>);

impl SharedNetConfig {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn update(&self, f: impl FnOnce(&mut NetSpawnConfig)) {
        let mut cfg = self.0.write().unwrap();
        f(&mut cfg);
    }

    pub fn snapshot(&self) -> NetSpawnConfig {
        self.0.read().unwrap().clone()
    }
}

#[derive(Debug, Error)]
pub enum RunnerError {
    #[error("IO error: {0}")]
    Io(String),
    #[error("Process spawn failed: {0}")]
    Spawn(String),
    #[error("Process timed out after {0}s")]
    Timeout(u64),
    #[error("Process cancelled")]
    Cancelled,
    #[error("UTF-8 decode error")]
    Utf8,
}

impl From<RunnerError> for AppError {
    fn from(e: RunnerError) -> Self {
        match e {
            RunnerError::Io(s) => AppError::io(s),
            RunnerError::Spawn(s) => AppError::io_with_detail("spawn", s),
            RunnerError::Timeout(s) => AppError::internal(format!("timed out after {}s", s)),
            RunnerError::Cancelled => AppError::OperationCancelled,
            RunnerError::Utf8 => AppError::parse("UTF-8 decode error"),
        }
    }
}

/// Cooperative cancellation handle shared between the Task layer and a
/// running git process. `cancel()` is synchronous and may be called from
/// anywhere; clones observe the same state (watch channel, race-free).
///
/// 取消语义（PLAN §4.5）：运行中的进程经 Runner **终止进程确认后**才报
/// `Cancelled` —— 即先整树 kill，再 reap，然后才返回错误。
#[derive(Debug, Clone)]
pub struct CancelToken {
    inner: Arc<CancelInner>,
}

#[derive(Debug)]
struct CancelInner {
    tx: watch::Sender<bool>,
    rx: watch::Receiver<bool>,
}

impl CancelToken {
    pub fn new() -> Self {
        let (tx, rx) = watch::channel(false);
        Self {
            inner: Arc::new(CancelInner { tx, rx }),
        }
    }

    /// Signal cancellation. Idempotent.
    pub fn cancel(&self) {
        let _ = self.inner.tx.send(true);
    }

    pub fn is_cancelled(&self) -> bool {
        *self.inner.rx.borrow()
    }

    /// Resolves once (and only once) `cancel()` has been called.
    pub async fn cancelled(&self) {
        let _ = self.inner.rx.clone().wait_for(|cancelled| *cancelled).await;
    }
}

impl Default for CancelToken {
    fn default() -> Self {
        Self::new()
    }
}

/// Stdin mode for GitProcessRunner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StdinMode {
    /// stdin is connected to null device; any read from git will immediately error.
    Null,
    /// Write provided bytes to stdin once, then close.
    Feed,
}

/// Result of a completed git process.
#[derive(Debug, Clone)]
pub struct ProcessResult {
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub duration_ms: u64,
}

/// Binary-safe variant of [`ProcessResult`]: stdout is raw bytes (P4
/// `git cat-file blob` for image diff). stderr is lossily decoded for
/// diagnostics.
#[derive(Debug, Clone)]
pub struct RawResult {
    pub exit_code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: String,
    pub duration_ms: u64,
    /// Portion of `duration_ms` spent creating the process before the child
    /// ran (CreateProcess + job assignment + resume). Split out because on
    /// Windows this is the dominant per-call cost and it's the thing worth
    /// tuning — the git work itself is often a few milliseconds.
    pub spawn_ms: u64,
}

/// 对单个参数做凭据脱敏：`scheme://user:secret@host` → `scheme://***@host`。
/// clone/push 的 URL 可能内嵌 token（用户粘贴带凭据的 URL），日志里不能
/// 出现明文。只有 `://` 后到 `@` 之间含 `:`（user:pass 形态）才脱敏，
/// 纯 `user@host` 的用户名不是机密，保留。
fn sanitize_arg(arg: &str) -> std::borrow::Cow<'_, str> {
    let Some(scheme_end) = arg.find("://") else {
        return std::borrow::Cow::Borrowed(arg);
    };
    let rest = &arg[scheme_end + 3..];
    match rest.find('@') {
        Some(at) if rest[..at].contains(':') => {
            let mut out = String::with_capacity(arg.len());
            out.push_str(&arg[..scheme_end + 3]);
            out.push_str("***");
            out.push_str(&rest[at..]);
            std::borrow::Cow::Owned(out)
        }
        _ => std::borrow::Cow::Borrowed(arg),
    }
}

/// 把输出折叠成单行日志片段：按 `\r`/`\n` 切段（git 进度行以 `\r` 结尾）、
/// 去掉空段、` | ` 连接后取尾部 `max_chars` 字符。网络命令的远端回复
/// （`main -> main` / `Everything up-to-date`）在 stderr 尾部，这是判断
/// 「到底推没推过去」的权威证据。
pub(crate) fn compact_output(s: &str, max_chars: usize) -> String {
    let joined = s
        .split(['\r', '\n'])
        .filter(|seg| !seg.trim().is_empty())
        .collect::<Vec<_>>()
        .join(" | ");
    let len = joined.chars().count();
    if len <= max_chars {
        joined
    } else {
        joined.chars().skip(len - max_chars).collect()
    }
}

/// 参数拼成一行命令：逐个脱敏，含空白的整体加引号。tracing 的命令行
/// 日志与命令日志面板共用（面板额外剥掉 `-C <repo>` 前缀），两份展示
/// 必须同源，否则面板里看到的东西不可信。
pub(crate) fn format_args(args: &[&str]) -> String {
    args.iter()
        .map(|a| {
            let sanitized = sanitize_arg(a);
            if sanitized.contains(char::is_whitespace) {
                format!("\"{sanitized}\"")
            } else {
                sanitized.into_owned()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// spawn 前的执行日志（debug）：完整命令行（参数已脱敏）。一次推送
/// 能否复现、推到哪个 remote/branch，都靠这一行对账。
fn log_exec(program: &str, args: &[&str]) {
    tracing::debug!(program = %program, args = %format_args(args), "git exec");
}

/// 从参数里解读仓库归属：`-C <path>` 是引擎给每条仓库内命令加的前缀，
/// 也是**唯一**的工作目录通道（`CliEngine` 不用 `current_dir`）。
///
/// 取**第一个** `-C`：git 的全局选项必须排在子命令之前，所以我们自己那个
/// `-C` 一定在 `git commit -C <ref>` 这类子命令选项之前。返回 `-C` 的下标与
/// 路径哈希出的 [`RepoId`]（与 `RepoManager` 同一算法，可直接当键用）。
fn repo_arg(args: &[&str]) -> Option<(usize, RepoId)> {
    let at = args.iter().position(|a| *a == "-C")?;
    let path = args.get(at + 1)?;
    Some((at, RepoId::new(Path::new(path))))
}

/// 去掉 `-C <repo>` 后的 argv：面板本身就属于某个仓库，再带一遍路径是噪音
/// （且路径带空格时它会是整行里最难读的那段）。
fn strip_repo_arg<'a>(args: &[&'a str], at: usize) -> Vec<&'a str> {
    args.iter()
        .enumerate()
        .filter(|(i, _)| *i != at && *i != at + 1)
        .map(|(_, a)| *a)
        .collect()
}

/// 执行后的结果日志：成功 debug；非零退出 / 执行失败 warn（附 stderr
/// 尾部，网络命令的错误原因都写在 stderr 里）。
fn log_exit(program: &str, res: &Result<RawResult, AppError>) {
    match res {
        Ok(out) => {
            if out.exit_code == Some(0) {
                tracing::debug!(
                    program = %program,
                    ms = out.duration_ms,
                    spawn_ms = out.spawn_ms,
                    stdout_bytes = out.stdout.len(),
                    stderr_bytes = out.stderr.len(),
                    "git done"
                );
            } else {
                tracing::warn!(
                    program = %program,
                    exit = ?out.exit_code,
                    ms = out.duration_ms,
                    stderr = %compact_output(&out.stderr, 400),
                    "git exited nonzero"
                );
            }
        }
        Err(e) => {
            tracing::warn!(program = %program, error = %e, "git exec failed");
        }
    }
}

/// GitProcessRunner: spawn / cancel / kill / wait / streams / stdin / timeout / env.
///
/// 进程树 kill（PLAN P1）：cancel 与超时都经 [`proctree::TreeChild`] 终止
/// **整棵进程树** —— Windows 用 Job Object（`CREATE_SUSPENDED` → 收编 →
/// resume，`KILL_ON_JOB_CLOSE` 兜底），Unix 用进程组 `killpg(SIGKILL)`。
pub struct GitProcessRunner {
    /// Default timeout for operations (seconds).
    default_timeout_secs: u64,
    /// Force UTF-8 locale.
    utf8_env: bool,
    /// Disable terminal prompts globally.
    no_prompt: bool,
    /// P7 spawn 配置（凭据注入 / 代理 / SSH），运行时可变。
    net_config: SharedNetConfig,
    /// 可选的隔离 git 配置路径；设了就注入 `GIT_CONFIG_GLOBAL` + `GIT_CONFIG_NOSYSTEM=1`，
    /// 绕过 `.cmd` wrapper 中间层。
    git_config_global: Option<String>,
    /// 本仓命令日志（诊断面板数据源，见 [`crate::core::oplog`]）。
    /// 未挂时是空操作——测试与 helper 子进程都不需要它。
    op_log: Option<Arc<OpLog>>,
}

enum RunOutcome {
    Done(Result<process::Output, RunnerError>),
    Cancelled,
}

impl GitProcessRunner {
    pub fn new(default_timeout_secs: u64) -> Self {
        Self {
            default_timeout_secs,
            utf8_env: true,
            no_prompt: true,
            net_config: SharedNetConfig::new(),
            git_config_global: None,
            op_log: None,
        }
    }

    /// 构造时指定共享 spawn 配置（P7：lib.rs 注入凭据 helper 配置）。
    pub fn with_net_config(default_timeout_secs: u64, net_config: SharedNetConfig) -> Self {
        Self {
            default_timeout_secs,
            utf8_env: true,
            no_prompt: true,
            net_config,
            git_config_global: None,
            op_log: None,
        }
    }

    /// 挂上本仓命令日志（lib.rs 启动时注入，管理器侧持有同一份 Arc）。
    pub fn with_op_log(mut self, op_log: Arc<OpLog>) -> Self {
        self.op_log = Some(op_log);
        self
    }

    /// 构造时指定隔离 git config 路径（测试专用）。runner 会自行注入
    /// `GIT_CONFIG_GLOBAL` + `GIT_CONFIG_NOSYSTEM=1`，无需再用 `.cmd` wrapper。
    pub fn with_git_config(
        default_timeout_secs: u64,
        git_config_global: impl Into<String>,
    ) -> Self {
        Self {
            default_timeout_secs,
            utf8_env: true,
            no_prompt: true,
            net_config: SharedNetConfig::new(),
            git_config_global: Some(git_config_global.into()),
            op_log: None,
        }
    }

    pub fn net_config(&self) -> SharedNetConfig {
        self.net_config.clone()
    }

    /// 把刚跑完的一条命令记进本仓命令日志（未挂 OpLog / 无仓库上下文时
    /// 空操作）。故意放在 runner —— 所有 git 子进程的唯一漏斗，而不是
    /// 每个 `GitEngine` 方法上：用户问的是「这个仓库到底跑了哪些 git 命令」,
    /// 包括 `status`/`diff` 这些由界面间接触发的读取。
    fn record_op(&self, args: &[&str], elapsed_ms: u64, res: &Result<RawResult, AppError>) {
        let Some(log) = self.op_log.as_ref() else {
            return;
        };
        let Some((at, repo)) = repo_arg(args) else {
            return;
        };
        let command = format_args(&strip_repo_arg(args, at));
        // stderr 只留压缩尾部 400 字符：完整输出可能几 MB，而面板要回答的是
        // "为什么挂了"；成功路径也留（网络命令的远端回复写在 stderr）。
        let stderr = match res {
            Ok(out) => compact_output(&out.stderr, 400),
            Err(e) => e.to_string(),
        };
        // 被信号杀死时 exit 为 None，但 duration/spawn 仍然有效。
        let (exit, duration_ms, spawn_ms, stdout_bytes) = match res {
            Ok(out) => (
                out.exit_code,
                out.duration_ms,
                out.spawn_ms,
                out.stdout.len(),
            ),
            Err(_) => (None, elapsed_ms, 0, 0),
        };
        log.record(
            repo,
            OpRecord {
                command: &command,
                exit,
                duration_ms,
                spawn_ms,
                stdout_bytes,
                stderr: &stderr,
            },
        );
    }

    /// Build a base command with common flags. `ssh` 为本条命令的 SSH
    /// 注入覆盖（普通命令传 `Inherit`，网络命令传仓库解析结果）。
    fn base_command(&self, git: &str, ssh: SshOverride) -> Command {
        let mut cmd = Command::new(git);
        if self.utf8_env {
            cmd.env("LC_ALL", "C.UTF-8");
            cmd.env("LANG", "C.UTF-8");
        }
        if self.no_prompt {
            cmd.env("GIT_TERMINAL_PROMPT", "0");
            cmd.env("GIT_EDITOR", "true");
            cmd.env("GIT_PAGER", "cat");
        }
        if let Some(cfg) = &self.git_config_global {
            cmd.env("GIT_CONFIG_GLOBAL", cfg);
            cmd.env("GIT_CONFIG_NOSYSTEM", "1");
        }

        // P7：凭据 helper / 代理 / SSH 注入（所有 git 进程统一生效）。
        let net = self.net_config.snapshot();
        if let Some(cred) = &net.credential {
            // 先空值重置再接自身 helper，屏蔽用户全局 helper 的过期凭据。
            for arg in &cred.args {
                cmd.arg(arg);
            }
            for (k, v) in &cred.env {
                cmd.env(k, v);
            }
        }
        match net.proxy_mode {
            ProxyMode::Inherit => {}
            ProxyMode::None => {
                for var in ProxyMode::PROXY_VARS {
                    cmd.env_remove(var);
                }
            }
            ProxyMode::Custom => {
                if let Some(url) = net.proxy_url.as_deref().filter(|s| !s.is_empty()) {
                    for var in ProxyMode::PROXY_VARS {
                        cmd.env(var, url);
                    }
                }
            }
        }
        // SSH 注入：per-call 覆盖（仓库级解析结果）优先于全局快照。
        // 双引号包裹密钥路径：GIT_SSH_COMMAND 经 shell 执行，含空格路径
        // 必须引住（Windows 用户名带空格时路径同样带空格）。
        match ssh {
            SshOverride::Inherit => {
                if let Some(key) = net.ssh_key_path.as_deref().filter(|s| !s.is_empty()) {
                    cmd.env("GIT_SSH_COMMAND", ssh_command_for_key(key));
                }
            }
            SshOverride::Suppress => {}
            SshOverride::Command(c) => {
                cmd.env("GIT_SSH_COMMAND", c);
            }
        }

        cmd.arg("-c").arg("core.quotepath=false");

        cmd
    }

    /// Run a git command to completion, returning stdout on success.
    pub async fn run(
        &self,
        git: &str,
        args: &[&str],
        stdin_mode: StdinMode,
        stdin_bytes: Option<&[u8]>,
        timeout_secs: Option<u64>,
    ) -> Result<ProcessResult, AppError> {
        self.run_with_token(git, args, stdin_mode, stdin_bytes, timeout_secs, None)
            .await
    }

    /// [`GitProcessRunner::run_with_token`] 带 per-call SSH 注入覆盖：
    /// 网络命令专用，由引擎按仓库配置解析后传入（见 [`SshOverride`]）。
    #[allow(clippy::too_many_arguments)]
    pub async fn run_with_ssh(
        &self,
        git: &str,
        args: &[&str],
        stdin_mode: StdinMode,
        stdin_bytes: Option<&[u8]>,
        timeout_secs: Option<u64>,
        cancel: Option<&CancelToken>,
        ssh: SshOverride,
    ) -> Result<ProcessResult, AppError> {
        let out = self
            .run_raw(
                git,
                args,
                stdin_mode,
                stdin_bytes,
                timeout_secs,
                cancel,
                ssh,
            )
            .await?;
        Ok(ProcessResult {
            exit_code: out.exit_code,
            stdout: String::from_utf8(out.stdout).map_err(|_| RunnerError::Utf8)?,
            stderr: out.stderr,
            duration_ms: out.duration_ms,
        })
    }

    /// [`GitProcessRunner::run`] with a cancellation token. Cancellation
    /// terminates the whole process tree (Job Object / process group) and
    /// only then fails with `OperationCancelled`.
    pub async fn run_with_token(
        &self,
        git: &str,
        args: &[&str],
        stdin_mode: StdinMode,
        stdin_bytes: Option<&[u8]>,
        timeout_secs: Option<u64>,
        cancel: Option<&CancelToken>,
    ) -> Result<ProcessResult, AppError> {
        let out = self
            .run_raw(
                git,
                args,
                stdin_mode,
                stdin_bytes,
                timeout_secs,
                cancel,
                SshOverride::Inherit,
            )
            .await?;
        Ok(ProcessResult {
            exit_code: out.exit_code,
            stdout: String::from_utf8(out.stdout).map_err(|_| RunnerError::Utf8)?,
            stderr: out.stderr,
            duration_ms: out.duration_ms,
        })
    }

    /// Binary-safe run: stdout returned as raw bytes (P4 `cat-file blob`).
    #[allow(clippy::too_many_arguments)]
    pub async fn run_raw(
        &self,
        git: &str,
        args: &[&str],
        stdin_mode: StdinMode,
        stdin_bytes: Option<&[u8]>,
        timeout_secs: Option<u64>,
        cancel: Option<&CancelToken>,
        ssh: SshOverride,
    ) -> Result<RawResult, AppError> {
        log_exec(git, args);
        let started = Instant::now();
        let mut cmd = self.base_command(git, ssh);
        cmd.args(args);
        cmd.stdout(process::Stdio::piped());
        cmd.stderr(process::Stdio::piped());

        match stdin_mode {
            StdinMode::Null => {
                cmd.stdin(process::Stdio::null());
            }
            StdinMode::Feed => {
                if stdin_bytes.is_some() {
                    cmd.stdin(process::Stdio::piped());
                } else {
                    cmd.stdin(process::Stdio::null());
                }
            }
        }

        let res = self
            .run_command_bytes(
                &mut cmd,
                stdin_mode,
                stdin_bytes,
                timeout_secs,
                cancel,
                None,
            )
            .await;
        log_exit(git, &res);
        self.record_op(args, started.elapsed().as_millis() as u64, &res);
        res
    }

    /// 流式 run（P7）：stderr 逐行（含 `\r` 分段）转发给 `on_line`，
    /// 返回值仍含完整 stderr（clone/fetch 进度 + 错误信息两用）。
    pub async fn run_streaming(
        &self,
        git: &str,
        args: &[&str],
        timeout_secs: Option<u64>,
        cancel: Option<&CancelToken>,
        on_line: Arc<dyn Fn(String) + Send + Sync>,
        ssh: SshOverride,
    ) -> Result<ProcessResult, AppError> {
        let started = Instant::now();
        let mut cmd = self.base_command(git, ssh);
        cmd.args(args);
        cmd.stdout(process::Stdio::piped());
        cmd.stderr(process::Stdio::piped());
        cmd.stdin(process::Stdio::null());

        let res = self
            .run_command_bytes(
                &mut cmd,
                StdinMode::Null,
                None,
                timeout_secs,
                cancel,
                Some(on_line),
            )
            .await;
        log_exit(git, &res);
        self.record_op(args, started.elapsed().as_millis() as u64, &res);
        res.and_then(|out| {
            let stdout = String::from_utf8(out.stdout).map_err(|_| RunnerError::Utf8)?;
            Ok(ProcessResult {
                exit_code: out.exit_code,
                stdout,
                stderr: out.stderr,
                duration_ms: out.duration_ms,
            })
        })
    }

    /// Execute an arbitrary command with the runner's timeout / cancel /
    /// tree-kill semantics. Public so the credential helper (P7) and tests
    /// can reuse the same底座 for non-git processes.
    pub async fn run_command(
        &self,
        cmd: &mut Command,
        stdin_mode: StdinMode,
        stdin_bytes: Option<&[u8]>,
        timeout_secs: Option<u64>,
        cancel: Option<&CancelToken>,
    ) -> Result<ProcessResult, AppError> {
        let out = self
            .run_command_bytes(cmd, stdin_mode, stdin_bytes, timeout_secs, cancel, None)
            .await?;
        Ok(ProcessResult {
            exit_code: out.exit_code,
            stdout: String::from_utf8(out.stdout).map_err(|_| RunnerError::Utf8)?,
            stderr: out.stderr,
            duration_ms: out.duration_ms,
        })
    }

    /// Core execution path returning raw stdout bytes. `stderr_forward`（P7）
    /// 提供时，stderr 逐行转发（clone 进度）且返回值仍含完整 stderr。
    async fn run_command_bytes(
        &self,
        cmd: &mut Command,
        stdin_mode: StdinMode,
        stdin_bytes: Option<&[u8]>,
        timeout_secs: Option<u64>,
        cancel: Option<&CancelToken>,
        stderr_forward: Option<Arc<dyn Fn(String) + Send + Sync>>,
    ) -> Result<RawResult, AppError> {
        // Safety net only: normal paths reap or kill explicitly. `kill_on_drop`
        // plus the Windows job's KILL_ON_JOB_CLOSE make even panic paths clean up.
        cmd.kill_on_drop(true);

        let started_at = Instant::now();
        let mut child = TreeChild::spawn(cmd)
            .await
            .map_err(|e| RunnerError::Spawn(e.to_string()))?;
        let spawn_ms = started_at.elapsed().as_millis() as u64;

        // Feed mode: write once, then close. Feeding runs concurrently so a
        // large payload cannot deadlock on a full pipe; if the overall
        // timeout fires, the killed process closes the pipe and the feed
        // task unwinds.
        if let (StdinMode::Feed, Some(bytes)) = (stdin_mode, stdin_bytes) {
            if let Some(mut stdin) = child.take_stdin() {
                let bytes = bytes.to_vec();
                tokio::spawn(async move {
                    let _ = stdin.write_all(&bytes).await;
                });
            }
        }

        // P7 流式 stderr：按块读取，遇 `\n` / `\r` 即切段转发 + 累积
        // （替代 wait_with_output 的 stderr 收集）。
        //
        // 不能用 read_until(b'\n')：git 的 --progress 行更新以 `\r` 结尾、
        // 不写 `\n`（`\n` 只在阶段 done 时出现），按行等 `\n` 会把整个
        // 下载阶段的进度积攒到 EOF 才转发 —— 前端全程收不到进度，表现为
        // “卡住”。不完整段按字节保留到下一块，多字节 UTF-8 不会被截断。
        let stderr_task = stderr_forward.map(|fwd| {
            let pipe = child.take_stderr();
            tokio::spawn(async move {
                let mut collected: Vec<u8> = Vec::new();
                if let Some(pipe) = pipe {
                    let mut reader = tokio::io::BufReader::new(pipe);
                    let mut pending: Vec<u8> = Vec::new();
                    let mut chunk = [0u8; 8192];
                    loop {
                        match reader.read(&mut chunk).await {
                            Ok(0) | Err(_) => break,
                            Ok(n) => {
                                collected.extend_from_slice(&chunk[..n]);
                                forward_complete_segments(&mut pending, &chunk[..n], &mut |s| {
                                    fwd(s);
                                });
                            }
                        }
                    }
                    if !pending.is_empty() {
                        fwd(String::from_utf8_lossy(&pending).into_owned());
                    }
                }
                collected
            })
        });

        let timeout_dur = Duration::from_secs(timeout_secs.unwrap_or(self.default_timeout_secs));
        let cancel = cancel.cloned().unwrap_or_default();

        let outcome = timeout(timeout_dur, async {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => RunOutcome::Cancelled,
                output = child.wait_with_output() =>
                    RunOutcome::Done(decode(output)),
            }
        })
        .await;

        // The select future has been consumed above, so `child` is ours again.
        match outcome {
            // Timed out: kill the tree, reap, report.
            Err(_elapsed) => {
                child.kill_tree();
                let _ = child.wait().await;
                if let Some(t) = stderr_task {
                    let _ = t.await;
                }
                Err(RunnerError::Timeout(timeout_dur.as_secs()).into())
            }
            Ok(RunOutcome::Cancelled) => {
                child.kill_tree();
                let _ = child.wait().await;
                if let Some(t) = stderr_task {
                    let _ = t.await;
                }
                Err(RunnerError::Cancelled.into())
            }
            Ok(RunOutcome::Done(Err(e))) => {
                if let Some(t) = stderr_task {
                    let _ = t.await;
                }
                Err(e.into())
            }
            Ok(RunOutcome::Done(Ok(output))) => {
                let exit_code = output.status.code();
                let stderr = match stderr_task {
                    Some(t) => match t.await {
                        Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
                        Err(_) => String::from_utf8_lossy(&output.stderr).into_owned(),
                    },
                    None => String::from_utf8_lossy(&output.stderr).into_owned(),
                };
                Ok(RawResult {
                    exit_code,
                    stdout: output.stdout,
                    stderr,
                    duration_ms: started_at.elapsed().as_millis() as u64,
                    spawn_ms,
                })
            }
        }
    }
}

fn decode(output: io::Result<process::Output>) -> Result<process::Output, RunnerError> {
    output.map_err(|e| RunnerError::Io(e.to_string()))
}

/// 把一个读入块并入 `pending`，将其中所有完整段（以 `\n` 或 `\r` 结尾）
/// 经 `fwd` 转发；无终止符的尾部留待下一块，多字节 UTF-8 因此不会被
/// 截断。空段（如 `\r\n` 的 `\r` 后、连续分隔符之间）不转发。
fn forward_complete_segments<F: FnMut(String)>(pending: &mut Vec<u8>, chunk: &[u8], fwd: &mut F) {
    pending.extend_from_slice(chunk);
    let mut start = 0;
    for (i, b) in pending.iter().enumerate() {
        if *b == b'\n' || *b == b'\r' {
            if i > start {
                fwd(String::from_utf8_lossy(&pending[start..i]).into_owned());
            }
            start = i + 1;
        }
    }
    pending.drain(..start);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ssh_command_quotes_paths_with_spaces() {
        // Windows 用户名带空格 → 密钥路径带空格：必须整体引住，否则
        // shell 把路径拆成多个 argv。传 Some("ssh") 固定 ssh 名，避开
        // resolve_ssh_exe 对系统 PATH 的依赖。
        assert_eq!(
            ssh_command_for_key_with(Some("ssh"), r"C:\Users\John Doe\.ssh\id_ed25519"),
            r#""ssh" -i "C:\Users\John Doe\.ssh\id_ed25519" -o IdentitiesOnly=yes"#
        );
        // POSIX 路径同样引住；sh 双引号内反斜杠后接非特殊字符时原样保留。
        assert_eq!(
            ssh_command_for_key_with(Some("ssh"), "/home/u/.ssh/id_ed25519"),
            "\"ssh\" -i \"/home/u/.ssh/id_ed25519\" -o IdentitiesOnly=yes"
        );
    }

    #[test]
    fn ssh_override_default_is_inherit() {
        assert_eq!(SshOverride::default(), SshOverride::Inherit);
    }

    #[test]
    fn sanitize_arg_masks_user_password_urls() {
        // user:pass 形态 → 机密段脱敏，scheme/host/path 保留。
        assert_eq!(
            sanitize_arg("https://user:ghp_token123@github.com/a/b.git"),
            "https://***@github.com/a/b.git"
        );
        // 纯用户名不是机密：保留。
        assert_eq!(
            sanitize_arg("ssh://git@github.com/a/b.git"),
            "ssh://git@github.com/a/b.git"
        );
        // 无 scheme / 无 @ / 无冒号：原样。
        assert_eq!(sanitize_arg("origin"), "origin");
        assert_eq!(sanitize_arg("main"), "main");
        assert_eq!(sanitize_arg("C:\\some path\\repo"), "C:\\some path\\repo");
        // URL 里 @ 在 scheme 前（如邮件参数）不误伤：无 :// 不处理。
        assert_eq!(sanitize_arg("a@b:c"), "a@b:c");
    }

    #[test]
    fn repo_arg_finds_repo_and_ignores_subcommand_flags() {
        let repo = "/tmp/some repo";
        let args = ["-C", repo, "status", "--porcelain"];
        let (at, id) = repo_arg(&args).expect("leading -C must yield a repo");
        assert_eq!(at, 0);
        assert_eq!(id, RepoId::new(Path::new(repo)));
        // 面板里去掉 `-C <repo>`，保留其余参数。
        assert_eq!(strip_repo_arg(&args, at), ["status", "--porcelain"]);

        // `-C` 排在子命令之后（如 `git -c x -C repo log`）：仍能识别，
        // 且 `git commit -C <ref>` 这类子命令选项不会抢先被当成仓库。
        let args = ["-c", "core.quotepath=false", "-C", repo, "log", "-1"];
        assert_eq!(repo_arg(&args).unwrap().0, 2);
        let args = ["-C", repo, "commit", "-C", "HEAD"];
        assert_eq!(repo_arg(&args).unwrap().0, 0);

        // 无仓库上下文（clone）：不记录属任何仓库。
        assert!(repo_arg(&["clone", "--", "url", "dest"]).is_none());
        // 尾巴上的裸 `-C`：无值，不当仓库。
        assert!(repo_arg(&["status", "-C"]).is_none());
    }

    #[test]
    fn format_args_masks_and_quotes() {
        assert_eq!(
            format_args(&["push", "https://u:p@h/r.git", "main"]),
            "push https://***@h/r.git main"
        );
        assert_eq!(
            format_args(&["-C", "/tmp/a b", "log"]),
            "-C \"/tmp/a b\" log"
        );
    }

    #[test]
    fn compact_output_joins_segments_and_takes_tail() {
        // git 进度行以 \r 结尾：折叠为 " | " 连接，空段丢弃。
        assert_eq!(
            compact_output("Enumerating 1\r\nCounting 2\r", 400),
            "Enumerating 1 | Counting 2"
        );
        // 超长：从尾部截断（远端回复在尾部）。
        let long = compact_output("\r\n\r\nabcdefghijklmnopqrstuvwxyz", 10);
        assert_eq!(long, "qrstuvwxyz");
        // 空输入。
        assert_eq!(compact_output("", 400), "");
    }

    fn runner() -> GitProcessRunner {
        GitProcessRunner::new(60)
    }

    fn long_lived_cmd() -> Command {
        #[cfg(windows)]
        {
            // Single arg after /c: cmd.exe runs the whole string; ping output
            // is consumed by our pipe reader, so no redirection is needed.
            let mut cmd = Command::new("cmd");
            cmd.arg("/c").arg("ping -n 30 127.0.0.1");
            cmd
        }
        #[cfg(not(windows))]
        {
            let mut cmd = Command::new("sleep");
            cmd.arg("30");
            cmd
        }
    }

    /// `run_command` leaves stdio to the caller (generic底座); git-level
    /// tests need piped output for ProcessResult to be meaningful.
    fn piped(cmd: &mut Command) {
        cmd.stdout(process::Stdio::piped())
            .stderr(process::Stdio::piped());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn run_command_succeeds() {
        let r = runner();
        let mut cmd = Command::new("git");
        cmd.args(["--version"]);
        piped(&mut cmd);
        let res = r
            .run_command(&mut cmd, StdinMode::Null, None, Some(30), None)
            .await
            .expect("git --version must succeed");
        assert_eq!(res.exit_code, Some(0));
        assert!(res.stdout.contains("git version"), "{}", res.stdout);
        assert!(res.duration_ms > 0);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn timeout_kills_process_and_reports() {
        let r = runner();
        let mut cmd = long_lived_cmd();
        let started = Instant::now();
        let err = r
            .run_command(&mut cmd, StdinMode::Null, None, Some(1), None)
            .await
            .expect_err("must time out");
        // Killed well before the 30s command finishes.
        assert!(started.elapsed() < Duration::from_secs(10));
        assert!(matches!(
            err,
            AppError::Internal { .. } | AppError::Io { .. }
        ));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn cancel_token_terminates_process_tree() {
        let r = runner();
        let token = CancelToken::new();
        let mut cmd = long_lived_cmd();

        let canceller = {
            let token = token.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(200)).await;
                token.cancel();
            })
        };

        let started = Instant::now();
        let err = r
            .run_command(&mut cmd, StdinMode::Null, None, Some(30), Some(&token))
            .await
            .expect_err("must be cancelled");
        canceller.await.unwrap();

        assert!(
            started.elapsed() < Duration::from_secs(10),
            "must kill promptly"
        );
        assert!(
            matches!(err, AppError::OperationCancelled),
            "expected OperationCancelled, got {err:?}"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn cancel_that_arrives_after_completion_loses_the_race() {
        // Process finishes before cancellation: result wins, cancel is moot.
        let r = runner();
        let token = CancelToken::new();
        let mut cmd = Command::new("git");
        cmd.args(["--version"]);
        piped(&mut cmd);
        let res = r
            .run_command(&mut cmd, StdinMode::Null, None, Some(30), Some(&token))
            .await
            .expect("completing process must succeed");
        assert_eq!(res.exit_code, Some(0));
        assert!(!token.is_cancelled());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn feed_mode_writes_stdin_and_closes() {
        let r = runner();
        // hash-object works outside a repository without -w.
        let res = r
            .run(
                "git",
                &["hash-object", "--stdin"],
                StdinMode::Feed,
                Some(b"ibexgit feed stdin\n"),
                Some(30),
            )
            .await
            .expect("hash-object must succeed");
        assert_eq!(res.exit_code, Some(0));
        let sha = res.stdout.trim();
        assert_eq!(sha.len(), 40, "expected 40-char object id, got {sha:?}");
    }

    #[test]
    fn cancel_token_state_transitions() {
        let token = CancelToken::new();
        assert!(!token.is_cancelled());
        token.cancel();
        assert!(token.is_cancelled());
        // Idempotent.
        token.cancel();
        assert!(token.is_cancelled());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn cancelled_future_resolves_for_all_clones() {
        let token = CancelToken::new();
        let a = token.clone();
        let b = token.clone();
        let waiter = {
            let b = b.clone();
            tokio::spawn(async move { b.cancelled().await })
        };
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!waiter.is_finished(), "must not resolve before cancel");
        a.cancel();
        tokio::time::timeout(Duration::from_secs(2), waiter)
            .await
            .expect("clone must observe cancellation")
            .unwrap();
        assert!(b.is_cancelled());
    }

    // ---- forward_complete_segments（clone --progress 流式切段）----

    #[test]
    fn segments_forward_on_cr_without_newline() {
        // git --progress 的真实形态：\r 结尾、无 \n。必须在收到块的当下
        // 就转发，而不是等 \n/EOF —— 否则整个下载阶段进度为空。
        let mut pending: Vec<u8> = Vec::new();
        let mut out: Vec<String> = Vec::new();
        forward_complete_segments(
            &mut pending,
            b"Cloning into 'x'...\nReceiving objects:  0% (1/273)\rReceiving objects:   8%",
            &mut |s| out.push(s),
        );
        forward_complete_segments(&mut pending, b" (23/273)\r", &mut |s| out.push(s));
        assert_eq!(
            out,
            vec![
                "Cloning into 'x'...",
                "Receiving objects:  0% (1/273)",
                "Receiving objects:   8% (23/273)",
            ]
        );
        assert!(pending.is_empty());
    }

    #[test]
    fn crlf_yields_single_segment_no_empties() {
        let mut pending: Vec<u8> = Vec::new();
        let mut out: Vec<String> = Vec::new();
        forward_complete_segments(&mut pending, b"a\r\n\r\nb", &mut |s| out.push(s));
        assert_eq!(out, vec!["a"]);
        assert_eq!(pending, b"b");
    }

    #[test]
    fn multibyte_utf8_split_across_chunks_survives() {
        // 中文目的路径横跨两个读块：字节级缓冲保证不产生 U+FFFD。
        let mut pending: Vec<u8> = Vec::new();
        let mut out: Vec<String> = Vec::new();
        let line = format!("Cloning into '{}'...", "仓库目录");
        let bytes = line.as_bytes();
        let mid = bytes.len() / 2; // 必落在某个多字节序列中间
        forward_complete_segments(&mut pending, &bytes[..mid], &mut |s| out.push(s));
        forward_complete_segments(&mut pending, &bytes[mid..], &mut |s| out.push(s));
        assert!(out.is_empty(), "no terminator yet");
        assert_eq!(String::from_utf8_lossy(&pending), line);
        forward_complete_segments(&mut pending, b"\n", &mut |s| out.push(s));
        assert_eq!(out, vec![line]);
    }
}
