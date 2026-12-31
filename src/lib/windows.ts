/**
 * 独立窗口（P5+ 提交差异浮窗）。
 *
 * 为什么要独立窗口：主窗口的详情面板会随提交选择切换，做前后两次提交的
 * 对照时只能来回切；把一次提交的差异开成独立窗口就能并排看，且它只依赖
 * 不可变的提交对象，不需要跟随 watcher 刷新。
 *
 * 窗口内容由 SPA 路由 `/commit` 承接（见 src/routes/commit/+page.svelte）：
 * 生产环境 Tauri 对未命中的资源路径回落到 index.html，客户端路由照常接管。
 */
import { WebviewWindow } from "@tauri-apps/api/webviewWindow";
import { t } from "$lib/i18n";

/** 稳定标签：同一提交重复点按钮只聚焦已有窗口，不叠加。 */
export function commitWindowLabel(hash: string): string {
  return `commit-${hash.slice(0, 12)}`;
}

export interface CommitWindowArgs {
  /** RepoId（工作区路径的 FNV-1a 哈希），用于直接查询提交详情。 */
  id: string;
  /** 工作区根路径：仓库在本进程里被关掉时用于重新登记（repo_open 幂等）。 */
  root: string;
  hash: string;
  /** 提交首行消息，拼进窗口标题。 */
  subject: string;
}

/** 打开（或聚焦）某个提交的独立差异窗口。 */
export async function openCommitWindow(args: CommitWindowArgs): Promise<void> {
  const label = commitWindowLabel(args.hash);
  const existing = await WebviewWindow.getByLabel(label);
  if (existing) {
    await existing.unminimize().catch(() => {});
    await existing.setFocus();
    return;
  }
  const query = new URLSearchParams({
    id: args.id,
    root: args.root,
    hash: args.hash,
  });
  const win = new WebviewWindow(label, {
    url: `commit?${query.toString()}`,
    title: `${t("history.diffWindowTitle")} — ${args.subject}`,
    width: 1400,
    height: 860,
    minWidth: 820,
    minHeight: 480,
    center: true,
    // 独立窗口沿用系统标题栏：它没有主窗口的自定义 Tab/菜单栏，
    // 也就不需要再实现一套拖拽区与窗口按钮。
    decorations: true,
  });
  await new Promise<void>((resolve, reject) => {
    void win.once("tauri://created", () => resolve());
    void win.once("tauri://error", (e) => reject(e));
  });
}