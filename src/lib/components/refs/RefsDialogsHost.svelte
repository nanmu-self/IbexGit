<script lang="ts">
  /**
   * RefsDialogsHost (P6) — global owner of every refs dialog. Mounted once
   * in +page.svelte; entry points (sidebar, toolbar, history, tags view)
   * fire `RefAction`s through the bus and this host executes them with
   * toasts, undo anchors and refreshes (repos + refsdata).
   */
  import ConfirmDialog from "$lib/components/ui/confirm-dialog/ConfirmDialog.svelte";
  import InputDialog from "./dialogs/InputDialog.svelte";
  import NewBranchDialog from "./dialogs/NewBranchDialog.svelte";
  import NewTagDialog from "./dialogs/NewTagDialog.svelte";
  import ResetDialog from "./dialogs/ResetDialog.svelte";
  import CleanDialog from "./dialogs/CleanDialog.svelte";
  import CompareDialog from "./dialogs/CompareDialog.svelte";
  import PushDialog from "./dialogs/PushDialog.svelte";
  import PullDialog from "./dialogs/PullDialog.svelte";
  import MergeRebaseDialog from "./dialogs/MergeRebaseDialog.svelte";
  import StashDialog from "./dialogs/StashDialog.svelte";
  import StashDiffDialog from "./dialogs/StashDiffDialog.svelte";
  import BackupListDialog from "./dialogs/BackupListDialog.svelte";
  import RemoteDialog from "./dialogs/RemoteDialog.svelte";
  import InteractiveRebaseDialog from "./dialogs/InteractiveRebaseDialog.svelte";
  import { save } from "@tauri-apps/plugin-dialog";
  import { t } from "$lib/i18n";
  import { repos } from "$lib/stores/repos.svelte";
  import { refsData, loadRefsData } from "$lib/stores/refsdata.svelte";
  import { onRefAction, type RefAction } from "$lib/stores/refbus";
  import { conflictEntered, runFetch, runPull, runPush } from "$lib/stores/netops.svelte";
  import { showToast } from "$lib/stores/toast";
  import { git, recovery, normalizeError, type StashEntry } from "$lib/git";
  import type { BackupRef, StashPushMode } from "$lib/git/bindings";

  const active = $derived(repos.active);
  const repoId = $derived(repos.activeId);
  /**
   * Ref choices for merge/rebase/compare: local branches plus remote-tracking
   * ones. Remote branches are legitimate merge/rebase/compare targets (the
   * sidebar menu offers them), so the dialogs must be able to render them as
   * options instead of showing a blank select for a prefilled value.
   */
  const refChoices = $derived([...(active?.branches ?? []), ...refsData.remoteBranches]);

  async function refreshAll(): Promise<void> {
    const id = repoId;
    if (id !== null) {
      await repos.refresh(id);
      await loadRefsData(id);
    }
  }

  // ---- bus wiring ----
  $effect(() => {
    return onRefAction((a) => void handle(a));
  });

  async function handle(a: RefAction): Promise<void> {
    if (a.kind === "fetch") {
      if (repoId !== null) await runFetch(repoId, a.remote ?? null);
      return;
    }
    if (a.kind === "pull") {
      if (repoId !== null) {
        pullOpen = true;
      }
      return;
    }
    if (a.kind === "push") {
      if (repoId !== null) pushOpen = true;
      return;
    }
    if (a.kind === "stashView") {
      stashDiffEntry = refsData.stashes.find((s) => s.index === a.index) ?? null;
      stashDiffOpen = stashDiffEntry !== null;
      return;
    }
    if (a.kind === "stashDrop") {
      stashDropIndex = a.index;
      stashDropOpen = true;
      return;
    }
    if (a.kind === "reflogRestore") {
      askReflogRestore(a.hash, a.subject);
      return;
    }
    switch (a.kind) {
      case "newBranch":
        newBranchStart = a.start ?? "";
        newBranchOpen = true;
        break;
      case "renameBranch":
        renameTarget = a.name;
        renameValue = a.name;
        renameOpen = true;
        break;
      case "setUpstream":
        upstreamTarget = a.branch;
        upstreamValue = a.upstream ?? "";
        upstreamOpen = true;
        break;
      case "deleteBranch":
        await askDeleteBranch(a.name);
        break;
      case "deleteRemoteBranch":
        deleteRemoteTarget = { remote: a.remote, branch: a.branch };
        deleteRemoteOpen = true;
        break;
      case "editDescription":
        await openDescription(a.name);
        break;
      case "worktree":
        openWorktree(a.rev);
        break;
      case "archive":
        await runArchive(a.rev);
        break;
      case "interactiveRebase":
        interactiveUpstream = a.upstream;
        interactiveOpen = true;
        break;
      case "reset":
        resetInitialTarget = a.initialTarget ?? "";
        resetOpen = true;
        break;
      case "clean":
        await openClean();
        break;
      case "stashPush":
        stashPushOpen = true;
        break;
      case "backups":
        await openBackups();
        break;
      case "newTag":
        tagTarget = a.target ?? "HEAD";
        tagOpen = true;
        break;
      case "deleteTag":
        deleteTagTarget = a.name;
        deleteTagOpen = true;
        break;
      case "addRemote":
        remoteEditName = "";
        remoteEditUrl = "";
        remoteOpen = true;
        break;
      case "editRemote": {
        const r = refsData.remotes.find((x) => x.name === a.name);
        remoteEditName = a.name;
        remoteEditUrl = r?.fetch_url ?? "";
        remoteOpen = true;
        break;
      }
      case "removeRemote":
        removeRemoteTarget = a.name;
        removeRemoteOpen = true;
        break;
      case "merge":
        mergeMode = "merge";
        mergeInitialTarget = a.target;
        mergeOpen = true;
        break;
      case "rebase":
        mergeMode = "rebase";
        mergeInitialTarget = a.target;
        mergeOpen = true;
        break;
      case "compare":
        compareLeft = a.left;
        compareRight = a.right ?? repos.active?.branch ?? "";
        compareOpen = true;
        break;
    }
  }

  // ---- compare dialog state ----
  let compareOpen = $state(false);
  let compareLeft = $state("");
  let compareRight = $state("");

  // ===================== branch =====================
  let newBranchOpen = $state(false);
  /** Optional start point (branch/tag/commit the new branch should point at). */
  let newBranchStart = $state("");
  let branchBusy = $state(false);

  async function submitNewBranch(
    name: string,
    dirty: "keep" | "stash" | "discard",
    force: boolean,
    checkout: boolean
  ): Promise<void> {
    if (repoId === null) return;
    branchBusy = true;
    try {
      let stashed = false;
      if (dirty === "stash") {
        // Only stash when there is something to stash — an empty `stash
        // push` creates no entry and a subsequent pop would fail.
        const status = await git.status(repoId);
        const hasChanges = status.some(
          (f) => f.staged || f.unstaged || f.conflict || f.untracked
        );
        if (hasChanges) {
          await git.stashPush(repoId, null, "all", true);
          stashed = true;
        }
      } else if (dirty === "discard") {
        // `reset --hard HEAD` via the recovery-backed command: the discarded
        // changes stay undoable (backup ref + track-A snapshot).
        await git.reset(repoId, "hard", "HEAD");
      }
      await git.createBranch(repoId, name, newBranchStart || undefined, force);
      if (checkout) {
        await git.checkoutBranch(repoId, name);
        if (stashed) await git.stashPop(repoId, 0);
      }
      newBranchOpen = false;
      showToast(
        "success",
        t(checkout ? "refs.newBranch.createdSwitched" : "refs.branchCreated", { name })
      );
      await refreshAll();
    } catch (e) {
      normalizeError(e);
    } finally {
      branchBusy = false;
    }
  }

  let renameOpen = $state(false);
  let renameTarget = $state("");
  let renameValue = $state("");

  async function submitRename(name: string): Promise<void> {
    if (repoId === null) return;
    branchBusy = true;
    try {
      await git.renameBranch(repoId, renameTarget, name);
      renameOpen = false;
      showToast("success", t("refs.branchRenamed", { old: renameTarget, name }));
      await refreshAll();
    } catch (e) {
      normalizeError(e);
    } finally {
      branchBusy = false;
    }
  }

  let upstreamOpen = $state(false);
  let upstreamTarget = $state("");
  let upstreamValue = $state("");

  async function submitUpstream(value: string): Promise<void> {
    if (repoId === null) return;
    branchBusy = true;
    try {
      await git.setUpstream(repoId, upstreamTarget, value || null);
      upstreamOpen = false;
      showToast("success", t("refs.upstreamSet", { branch: upstreamTarget }));
      await refreshAll();
    } catch (e) {
      normalizeError(e);
    } finally {
      branchBusy = false;
    }
  }

  // Delete: try the safe `-d` first; when git refuses ("not fully merged")
  // offer the destructive force-delete with an explicit warning.
  let deleteBranchTarget = $state<string | null>(null);
  let forceDelete = $state(false);
  let deleteBranchOpen = $state(false);

  async function askDeleteBranch(name: string): Promise<void> {
    if (repoId === null) return;
    deleteBranchTarget = name;
    forceDelete = false;
    try {
      await git.deleteBranch(repoId, name, false);
      showToast("success", t("refs.branchDeleted", { name }));
      await refreshAll();
    } catch (e) {
      const err = e as { message?: string };
      if (/not fully merged|not merged/i.test(err.message ?? "")) {
        forceDelete = true;
        deleteBranchOpen = true;
      } else {
        normalizeError(e);
      }
    }
  }

  async function confirmDeleteBranch(): Promise<void> {
    const name = deleteBranchTarget;
    if (repoId === null || !name) return;
    branchBusy = true;
    try {
      await git.deleteBranch(repoId, name, forceDelete);
      showToast("success", t("refs.branchDeleted", { name }));
      await refreshAll();
    } catch (e) {
      normalizeError(e);
    } finally {
      branchBusy = false;
    }
  }

  // ===================== remote branch extras =====================
  // Delete on the remote (git push --delete). Unlike the local delete this
  // is a network op and cannot be undone — always confirm.
  let deleteRemoteOpen = $state(false);
  let deleteRemoteTarget = $state<{ remote: string; branch: string } | null>(null);

  async function confirmDeleteRemoteBranch(): Promise<void> {
    const id = repoId;
    const target = deleteRemoteTarget;
    if (id === null || !target) return;
    branchBusy = true;
    try {
      await git.deleteRemoteBranch(id, target.remote, target.branch);
      deleteRemoteOpen = false;
      showToast(
        "success",
        t("refs.deleteRemote.done", { name: `${target.remote}/${target.branch}` })
      );
      await refreshAll();
    } catch (e) {
      normalizeError(e);
    } finally {
      branchBusy = false;
    }
  }

  // Branch description lives in `branch.<name>.description` (local config);
  // remote-tracking names are stored the same way, which is what GUIs do.
  let descOpen = $state(false);
  let descTarget = $state("");
  let descValue = $state("");
  let descBusy = $state(false);

  async function openDescription(name: string): Promise<void> {
    const id = repoId;
    if (id === null) return;
    descTarget = name;
    descValue = "";
    descOpen = true;
    try {
      descValue = (await git.branchDescription(id, name)) ?? "";
    } catch (e) {
      normalizeError(e);
    }
  }

  async function submitDescription(value: string): Promise<void> {
    const id = repoId;
    if (id === null) return;
    descBusy = true;
    try {
      // Empty input clears the key (`null` → git config --unset).
      await git.setBranchDescription(id, descTarget, value || null);
      descOpen = false;
      showToast("success", t("refs.description.done", { name: descTarget }));
    } catch (e) {
      normalizeError(e);
    } finally {
      descBusy = false;
    }
  }

  // Linked worktree: created next to the repo by default, then opened as a
  // new tab so the user lands in it instead of hunting for the directory.
  let worktreeOpen = $state(false);
  let worktreeRev = $state("");
  let worktreePath = $state("");
  let worktreeBusy = $state(false);

  function openWorktree(rev: string): void {
    const a = repos.active;
    if (!a) return;
    const sep = a.path.includes("\\") ? "\\" : "/";
    const cut = a.path.lastIndexOf(sep);
    const parent = cut > 0 ? a.path.slice(0, cut) : a.path;
    const short = rev.split("/").pop() ?? rev;
    worktreeRev = rev;
    worktreePath = `${parent}${sep}${a.name}-${short}`;
    worktreeOpen = true;
  }

  async function submitWorktree(path: string): Promise<void> {
    const id = repoId;
    if (id === null) return;
    worktreeBusy = true;
    try {
      await git.worktreeAdd(id, path, worktreeRev);
      worktreeOpen = false;
      showToast("success", t("refs.worktree.done", { path }));
      await repos.openPath(path);
    } catch (e) {
      normalizeError(e);
    } finally {
      worktreeBusy = false;
    }
  }

  // Archive: zip snapshot of the ref, written wherever the save dialog points.
  async function runArchive(rev: string): Promise<void> {
    const id = repoId;
    const a = repos.active;
    if (id === null || !a) return;
    const sep = a.path.includes("\\") ? "\\" : "/";
    const suggested = `${a.path}${sep}${rev.replace(/[\\/:]/g, "-")}.zip`;
    try {
      const out = await save({
        defaultPath: suggested,
        filters: [{ name: t("refs.archive.filter"), extensions: ["zip"] }],
      });
      if (!out) return;
      await git.archive(id, rev, out);
      showToast("success", t("refs.archive.done", { path: out }));
    } catch (e) {
      normalizeError(e);
    }
  }

  let interactiveOpen = $state(false);
  let interactiveUpstream = $state("");

  // ===================== reset / clean / backups =====================
  let resetOpen = $state(false);
  /** Prefilled target (e.g. opened as 撤销提交 from the history context menu). */
  let resetInitialTarget = $state("");
  let resetBusy = $state(false);
  /** Undo anchors of the most recent reset (one-click undo). */
  let lastReset = $state<{ backupRef: string; mode: string; snapshotId: string | null } | null>(
    null
  );

  async function executeReset(mode: string, target: string): Promise<void> {
    if (repoId === null) return;
    resetBusy = true;
    try {
      const undo = await git.reset(repoId, mode, target);
      lastReset = {
        backupRef: undo.backup_ref,
        mode,
        snapshotId: undo.snapshot_id,
      };
      showToast(
        "success",
        t("refs.reset.done", { mode, target }),
        t("refs.reset.undoHint"),
        10000,
        {
          label: t("refs.reset.undo"),
          run: () => void undoReset(),
        }
      );
      await refreshAll();
    } finally {
      resetBusy = false;
    }
  }

  async function undoReset(): Promise<void> {
    const u = lastReset;
    if (repoId === null || !u) return;
    try {
      await git.undoReset(repoId, u.backupRef, u.mode, u.snapshotId);
      lastReset = null;
      showToast("success", t("refs.reset.undone"));
      await refreshAll();
    } catch (e) {
      normalizeError(e);
    }
  }

  let cleanOpen = $state(false);
  let cleanPaths = $state<string[]>([]);
  let cleanLoading = $state(false);
  let cleanBusy = $state(false);

  async function openClean(): Promise<void> {
    if (repoId === null) return;
    cleanOpen = true;
    cleanLoading = true;
    try {
      cleanPaths = await git.cleanList(repoId);
    } catch (e) {
      normalizeError(e);
      cleanOpen = false;
    } finally {
      cleanLoading = false;
    }
  }

  async function confirmClean(selected: string[]): Promise<void> {
    if (repoId === null) return;
    cleanBusy = true;
    try {
      const snapId = await git.clean(repoId, selected);
      showToast(
        "success",
        t("refs.clean.done", { n: selected.length }),
        t("workspace.discardUndoHint"),
        8000,
        snapId
          ? {
              label: t("workspace.undo"),
              run: () => void restoreSnapshot(snapId),
            }
          : undefined
      );
      await refreshAll();
    } finally {
      cleanBusy = false;
    }
  }

  async function restoreSnapshot(snapshotId: string): Promise<void> {
    if (repoId === null) return;
    try {
      await recovery.restore(repoId, snapshotId);
      await refreshAll();
      showToast("success", t("workspace.restored"));
    } catch (e) {
      normalizeError(e);
    }
  }

  let backupsOpen = $state(false);
  let backupsLoading = $state(false);
  let backupsBusy = $state(false);

  async function openBackups(): Promise<void> {
    if (repoId === null) return;
    backupsOpen = true;
    backupsLoading = true;
    try {
      // The list itself is always fresh (not cached in refsData).
      backupRefs = await git.backupList(repoId);
    } catch (e) {
      normalizeError(e);
    } finally {
      backupsLoading = false;
    }
  }

  let backupRefs = $state<BackupRef[]>([]);

  async function deleteBackups(names: string[]): Promise<void> {
    if (repoId === null) return;
    backupsBusy = true;
    try {
      await git.backupDelete(repoId, names);
      backupRefs = backupRefs.filter((r) => !names.includes(r.full_name));
      showToast("success", t("refs.backups.deleted", { n: names.length }));
    } catch (e) {
      normalizeError(e);
    } finally {
      backupsBusy = false;
    }
  }

  // ===================== tags =====================
  let tagOpen = $state(false);
  let tagTarget = $state("HEAD");
  let tagBusy = $state(false);

  async function createTag(name: string, message: string | null, target: string): Promise<void> {
    if (repoId === null) return;
    tagBusy = true;
    try {
      await git.createTag(repoId, name, message, target);
      tagOpen = false;
      showToast("success", t("refs.tagCreated", { name }));
      await refreshAll();
    } catch (e) {
      normalizeError(e);
    } finally {
      tagBusy = false;
    }
  }

  let deleteTagOpen = $state(false);
  let deleteTagTarget = $state("");

  async function confirmDeleteTag(): Promise<void> {
    if (repoId === null) return;
    try {
      await git.deleteTag(repoId, deleteTagTarget);
      showToast("success", t("refs.tagDeleted", { name: deleteTagTarget }));
      await refreshAll();
    } catch (e) {
      normalizeError(e);
    }
  }

  // ===================== remotes =====================
  let remoteOpen = $state(false);
  let remoteEditName = $state("");
  let remoteEditUrl = $state("");
  let remoteBusy = $state(false);

  async function submitRemote(name: string, url: string): Promise<void> {
    if (repoId === null) return;
    remoteBusy = true;
    try {
      if (remoteEditName) {
        await git.setRemoteUrl(repoId, remoteEditName, url);
        showToast("success", t("refs.remote.urlSet", { name: remoteEditName }));
      } else {
        await git.addRemote(repoId, name, url);
        showToast("success", t("refs.remote.added", { name }));
      }
      remoteOpen = false;
      await refreshAll();
      // 新增远程后自动抓取一次：`git remote add` 只写 .git/config，不产生
      // refs/remotes/<name>/*，不抓取的话面板里这个远程永远是 0 个分支。
      // 抓取失败（URL 错 / 无网络 / 凭据取消）走 runFetch 自己的 toast，
      // 远程已添加不受影响。
      if (!remoteEditName && repoId !== null) {
        const id = repoId;
        void runFetch(id, name).then(() => loadRefsData(id));
      }
    } catch (e) {
      normalizeError(e);
    } finally {
      remoteBusy = false;
    }
  }

  let removeRemoteOpen = $state(false);
  let removeRemoteTarget = $state("");

  async function confirmRemoveRemote(): Promise<void> {
    if (repoId === null) return;
    try {
      await git.removeRemote(repoId, removeRemoteTarget);
      showToast("success", t("refs.remote.removed", { name: removeRemoteTarget }));
      await refreshAll();
    } catch (e) {
      normalizeError(e);
    }
  }

  // ===================== pull / push / merge / rebase =====================
  let pushOpen = $state(false);

  // 任务中心（P12）接管进度与结果提示：点击确认立即关闭对话框，操作后台
  // 执行（状态栏转圈 + 任务中心条目 + 完成后 toast）。runPush/runPull 内部
  // 吞错并提示，完成（无论成败）后刷新 refs 数据；仓库中途关闭等边缘场景
  // 静默兜底。
  function doPush(
    remote: string,
    branch: string,
    o: { forceWithLease: boolean; setUpstream: boolean; tags: boolean }
  ): void {
    const id = repoId;
    if (id === null) return;
    pushOpen = false;
    void runPush(id, remote, branch, o)
      .then(() => loadRefsData(id))
      .catch(() => {});
  }

  let pullOpen = $state(false);

  function doPull(
    remote: string | null,
    branch: string | null,
    mode: string,
    allowUnrelatedHistories: boolean
  ): void {
    const id = repoId;
    if (id === null) return;
    pullOpen = false;
    void runPull(id, remote, branch, mode as "merge" | "rebase" | "ff_only", allowUnrelatedHistories)
      .then(() => loadRefsData(id))
      .catch(() => {});
  }

  let mergeOpen = $state(false);
  let mergeMode = $state<"merge" | "rebase">("merge");
  let mergeInitialTarget = $state("");
  let mergeBusy = $state(false);

  async function doMergeRebase(
    mode: "merge" | "rebase",
    target: string,
    strategy: "merge_node" | "squash" | "rebase" | "ff_only",
    allowUnrelatedHistories: boolean
  ): Promise<void> {
    if (repoId === null) return;
    mergeBusy = true;
    try {
      if (mode === "merge") {
        const res = await git.merge(repoId, target, strategy, allowUnrelatedHistories);
        if (res.success) {
          showToast("success", t("refs.merge.done", { target }));
        } else if (!(await conflictEntered(repoId))) {
          // P8: conflict → the banner takes over; only a real failure toasts.
          showToast("error", res.message || t("refs.merge.failed"));
        }
      } else {
        try {
          await git.rebase(repoId, target);
          showToast("success", t("refs.rebase.done", { target }));
        } catch (e) {
          if (!(await conflictEntered(repoId))) throw e;
        }
      }
      await refreshAll();
    } finally {
      mergeBusy = false;
    }
  }

  // ===================== stash =====================
  let stashDiffOpen = $state(false);
  let stashDiffEntry = $state<StashEntry | null>(null);

  let stashDropOpen = $state(false);
  let stashDropIndex = $state(0);

  // 贮藏本地变更对话框（三种模式：全部 / 仅暂存 / 仅未暂存）。
  let stashPushOpen = $state(false);
  let stashPushBusy = $state(false);

  async function doStashPush(
    mode: StashPushMode,
    message: string | null,
    includeUntracked: boolean
  ): Promise<void> {
    if (repoId === null) return;
    stashPushBusy = true;
    try {
      await git.stashPush(repoId, message, mode, includeUntracked);
      stashPushOpen = false;
      showToast("success", t("refs.stash.pushed"));
      await refreshAll();
    } catch (e) {
      normalizeError(e);
    } finally {
      stashPushBusy = false;
    }
  }

  async function confirmStashDrop(): Promise<void> {
    if (repoId === null) return;
    try {
      await git.stashDrop(repoId, stashDropIndex);
      showToast("success", t("refs.stash.dropped"));
      await refreshAll();
    } catch (e) {
      normalizeError(e);
    }
  }

  // ===================== reflog restore =====================
  let reflogRestoreOpen = $state(false);
  let reflogRestoreTarget = $state<{ hash: string; subject: string } | null>(null);

  function askReflogRestore(hash: string, subject: string): void {
    reflogRestoreTarget = { hash, subject };
    reflogRestoreOpen = true;
  }

  async function confirmReflogRestore(): Promise<void> {
    const t0 = reflogRestoreTarget;
    if (repoId === null || !t0) return;
    try {
      const undo = await git.reset(repoId, "hard", t0.hash);
      lastReset = { backupRef: undo.backup_ref, mode: "hard", snapshotId: undo.snapshot_id };
      showToast(
        "success",
        t("refs.reflog.restored", { hash: t0.hash.slice(0, 7) }),
        t("refs.reset.undoHint"),
        10000,
        { label: t("refs.reset.undo"), run: () => void undoReset() }
      );
      await refreshAll();
    } catch (e) {
      normalizeError(e);
    }
  }
</script>

<!-- branch dialogs -->
<NewBranchDialog
  bind:open={newBranchOpen}
  busy={branchBusy}
  base={newBranchStart || repos.active?.branch || ""}
  onsubmit={submitNewBranch}
/>
<InputDialog
  bind:open={renameOpen}
  bind:value={renameValue}
  title={t("refs.rename.title", { name: renameTarget })}
  label={t("refs.rename.label")}
  busy={branchBusy}
  onsubmit={submitRename}
/>
<InputDialog
  bind:open={upstreamOpen}
  bind:value={upstreamValue}
  title={t("refs.upstream.title", { name: upstreamTarget })}
  label={t("refs.upstream.label")}
  placeholder="origin/main"
  busy={branchBusy}
  onsubmit={submitUpstream}
/>

<ConfirmDialog
  bind:open={deleteBranchOpen}
  title={t("refs.deleteBranch.title", { name: deleteBranchTarget ?? "" })}
  description={t("refs.deleteBranch.forceDesc")}
  confirmLabel={t("refs.deleteBranch.forceConfirm")}
  destructive
  onconfirm={confirmDeleteBranch}
>
  <p class="rounded-md bg-warning-surface px-2.5 py-2 text-xs text-warning dark:text-warning">
    {t("refs.deleteBranch.forceWarn")}
  </p>
</ConfirmDialog>

<!-- reset / clean / backups -->
<ResetDialog
  bind:open={resetOpen}
  initialTarget={resetInitialTarget}
  branches={active?.branches ?? []}
  busy={resetBusy}
  onexecute={executeReset}
/>
<CleanDialog
  bind:open={cleanOpen}
  paths={cleanPaths}
  loading={cleanLoading}
  busy={cleanBusy}
  onconfirm={confirmClean}
/>
<BackupListDialog
  bind:open={backupsOpen}
  refs={backupRefs}
  loading={backupsLoading}
  busy={backupsBusy}
  ondelete={deleteBackups}
  onrestore={(name) => askReflogRestore(name, name)}
/>

<!-- tags -->
<NewTagDialog bind:open={tagOpen} target={tagTarget} busy={tagBusy} oncreate={createTag} />
<ConfirmDialog
  bind:open={deleteTagOpen}
  title={t("refs.deleteTag.title", { name: deleteTagTarget })}
  description={t("refs.deleteTag.desc")}
  confirmLabel={t("common.delete")}
  destructive
  onconfirm={confirmDeleteTag}
/>

<!-- remotes -->
<RemoteDialog
  bind:open={remoteOpen}
  editName={remoteEditName}
  initialUrl={remoteEditUrl}
  busy={remoteBusy}
  onsubmit={submitRemote}
/>
<ConfirmDialog
  bind:open={removeRemoteOpen}
  title={t("refs.remote.removeTitle", { name: removeRemoteTarget })}
  description={t("refs.remote.removeDesc")}
  confirmLabel={t("common.delete")}
  destructive
  onconfirm={confirmRemoveRemote}
/>

<!-- pull / push / merge / rebase -->
<PushDialog
  bind:open={pushOpen}
  remotes={refsData.remotes}
  branch={active?.branch ?? ""}
  hasUpstream={!!active?.branches.find((b) => b.current)?.upstream}
  onpush={doPush}
/>
<PullDialog
  bind:open={pullOpen}
  {repoId}
  remotes={refsData.remotes}
  branches={active?.branches ?? []}
  currentBranch={active?.branch ?? ""}
  upstream={active?.branches.find((b) => b.current)?.upstream ?? null}
  onpull={doPull}
/>
<MergeRebaseDialog
  bind:open={mergeOpen}
  bind:mode={mergeMode}
  branches={refChoices}
  currentBranch={active?.branch ?? ""}
  initialTarget={mergeInitialTarget}
  {repoId}
  busy={mergeBusy}
  onexecute={doMergeRebase}
/>

<!-- remote branch extras: delete / description / worktree / interactive rebase -->
<ConfirmDialog
  bind:open={deleteRemoteOpen}
  title={t("refs.deleteRemote.title", {
    name: deleteRemoteTarget ? `${deleteRemoteTarget.remote}/${deleteRemoteTarget.branch}` : "",
  })}
  description={t("refs.deleteRemote.desc", {
    remote: deleteRemoteTarget?.remote ?? "",
    branch: deleteRemoteTarget?.branch ?? "",
  })}
  confirmLabel={t("common.delete")}
  destructive
  onconfirm={confirmDeleteRemoteBranch}
/>
<InputDialog
  bind:open={descOpen}
  bind:value={descValue}
  title={t("refs.description.title", { name: descTarget })}
  description={t("refs.description.desc")}
  label={t("refs.description.label")}
  allowEmpty
  busy={descBusy}
  onsubmit={submitDescription}
/>
<InputDialog
  bind:open={worktreeOpen}
  bind:value={worktreePath}
  title={t("refs.worktree.title")}
  description={t("refs.worktree.desc", { name: worktreeRev })}
  label={t("refs.worktree.label")}
  busy={worktreeBusy}
  onsubmit={submitWorktree}
/>
<InteractiveRebaseDialog
  bind:open={interactiveOpen}
  {repoId}
  upstream={interactiveUpstream}
  ondone={refreshAll}
/>

<!-- compare -->
<CompareDialog
  bind:open={compareOpen}
  branches={refChoices}
  tags={refsData.tags}
  initialLeft={compareLeft}
  initialRight={compareRight}
  {repoId}
/>

<!-- stash -->
<StashDialog bind:open={stashPushOpen} busy={stashPushBusy} onsubmit={doStashPush} />
<StashDiffDialog bind:open={stashDiffOpen} entry={stashDiffEntry} {repoId} />
<ConfirmDialog
  bind:open={stashDropOpen}
  title={t("refs.stash.dropTitle", { index: stashDropIndex })}
  description={t("refs.stash.dropDesc")}
  confirmLabel={t("common.delete")}
  destructive
  onconfirm={confirmStashDrop}
/>

<!-- reflog restore -->
<ConfirmDialog
  bind:open={reflogRestoreOpen}
  title={t("refs.reflog.restoreTitle")}
  description={t("refs.reflog.restoreDesc", {
    branch: repos.active?.branch || t("common.unknown"),
    hash: reflogRestoreTarget?.hash.slice(0, 7) ?? "",
  })}
  confirmLabel={t("refs.reflog.restoreConfirm")}
  destructive
  onconfirm={() => {
    void confirmReflogRestore();
    reflogRestoreTarget = null;
  }}
>
  <div class="rounded-md border p-2 text-xs text-muted-foreground">
    {reflogRestoreTarget?.subject}
  </div>
</ConfirmDialog>
