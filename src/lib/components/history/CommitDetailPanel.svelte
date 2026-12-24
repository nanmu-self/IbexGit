<script lang="ts">
  // P5 提交详情面板: metadata + changed files (list/tree) + diff reuse
  // (DiffViewer, source=commit, read-only) + "restore this file version".
  //
  // 两种排布（variant）：
  // - panel：嵌在历史视图右侧的竖条，宽度由 settings.historyDetailWidth 控制；
  // - window：独立窗口（/commit 路由）里的整窗视图，左侧文件树 + 右侧差异
  //   并排，便于和主窗口里另一次提交对照着看。
  import { fade } from "svelte/transition";
  import { Button } from "$lib/components/ui/button";
  import { ConfirmDialog } from "$lib/components/ui/confirm-dialog";
  import { Tree, type TreeNode } from "$lib/components/ui/tree";
  import DiffViewer from "$lib/components/diff/DiffViewer.svelte";
  import { t } from "$lib/i18n";
  import {
    git,
    recovery,
    normalizeError,
    EMPTY_TREE_SHA,
    type CommitDetail,
    type DiffModel,
  } from "$lib/git";
  import { repos } from "$lib/stores/repos.svelte";
  import { settings } from "$lib/stores/settings.svelte";
  import { showToast } from "$lib/stores/toast";
  import { requestRefAction } from "$lib/stores/refbus";
  import { fileView } from "$lib/stores/fileview.svelte";
  import { openCommitWindow } from "$lib/windows";
  import List from "@lucide/svelte/icons/list";
  import FolderTree from "@lucide/svelte/icons/folder-tree";
  import Copy from "@lucide/svelte/icons/copy";
  import History from "@lucide/svelte/icons/history";
  import TextSelect from "@lucide/svelte/icons/text-select";
  import DiffFileIcon from "@lucide/svelte/icons/file-diff";
  import Tag from "@lucide/svelte/icons/tag";
  import AppWindow from "@lucide/svelte/icons/app-window";

  let {
    hash,
    onClose,
    repoId = null,
    variant = "panel",
  }: {
    /** Commit under inspection; null hides the panel. */
    hash: string | null;
    onClose: () => void;
    /** Window variant: the repo the commit belongs to (no tab context). */
    repoId?: string | null;
    variant?: "panel" | "window";
  } = $props();

  const isWindow = $derived(variant === "window");

  let detail = $state<CommitDetail | null>(null);
  let loading = $state(false);
  let viewMode = $state<"list" | "tree">("list");
  let selectedFile = $state<string | null>(null);
  let diffModel = $state<DiffModel | null>(null);
  let diffLoading = $state(false);
  let restoreOpen = $state(false);
  let restorePath = $state<string | null>(null);
  let treeCollapsed = $state<string[]>([]);

  const parent = $derived(detail?.parent ?? null);

  /** Repo under inspection: the active tab (panel) or the window's own id. */
  function currentRepoId(): string | null {
    return isWindow ? repoId : repos.activeId;
  }

  // ---- load detail whenever the selection changes ----
  $effect(() => {
    const id = currentRepoId();
    const h = hash;
    // Panel: refetch after a watcher refresh (new tags/refs may re-parent).
    // Window: the commit object is immutable, no refresh coupling.
    const refreshMark = isWindow ? 0 : repos.active?.lastRefreshMs;
    if (!id || !h) {
      detail = null;
      selectedFile = null;
      diffModel = null;
      return;
    }
    loading = true;
    selectedFile = null;
    diffModel = null;
    git
      .commitDetail(id, h)
      .then((d) => {
        if (hash === h && currentRepoId() === id) detail = d;
      })
      .catch((e) => normalizeError(e))
      .finally(() => {
        if (hash === h) loading = false;
      });
    void refreshMark;
  });

  // ---- load the file diff (old_rev = parent or empty tree) ----
  $effect(() => {
    const id = currentRepoId();
    const h = hash;
    const file = selectedFile;
    const p = parent;
    if (!id || !h || !file) {
      diffModel = null;
      return;
    }
    diffLoading = true;
    const oldRev = p ?? EMPTY_TREE_SHA;
    git
      .diff(id, "commit", oldRev, h, [file])
      .then((m) => {
        if (selectedFile === file && hash === h) diffModel = m;
      })
      .catch((e) => {
        normalizeError(e);
        diffModel = null;
      })
      .finally(() => {
        if (selectedFile === file) diffLoading = false;
      });
  });

  // ---- changed-file tree nodes (viewMode = tree) ----
  const treeNodes = $derived.by<TreeNode[]>(() => {
    const files = detail?.files ?? [];
    if (files.length === 0) return [];

    interface Dir {
      dirs: Map<string, Dir>;
      leaves: CommitDetail["files"];
    }
    const root: Dir = { dirs: new Map(), leaves: [] };
    for (const f of files) {
      const parts = f.path.split("/");
      let cur = root;
      for (let i = 0; i < parts.length - 1; i++) {
        let next = cur.dirs.get(parts[i]);
        if (!next) {
          next = { dirs: new Map(), leaves: [] };
          cur.dirs.set(parts[i], next);
        }
        cur = next;
      }
      cur.leaves.push(f);
    }
    const toNodes = (dir: Dir): TreeNode[] => {
      const nodes: TreeNode[] = [];
      for (const [name, sub] of dir.dirs) {
        nodes.push({
          id: `dir:${name}:${sub.leaves.length}`,
          label: name,
          badge: count(sub),
          children: toNodes(sub),
        });
      }
      for (const f of dir.leaves) {
        nodes.push({
          id: `file:${f.path}`,
          label: f.path.split("/").pop() ?? f.path,
          payload: f.path,
          trailing: f.status,
        });
      }
      return nodes;
    };
    const count = (dir: Dir): number =>
      dir.leaves.length +
      [...dir.dirs.values()].reduce((n, d) => n + count(d), 0);
    return toNodes(root);
  });

  const treeExpanded = $derived.by(() => {
    // All directories expanded except those the user collapsed.
    const all = new Set<string>();
    const walk = (nodes: TreeNode[]): void => {
      for (const n of nodes) {
        if (n.children) {
          all.add(n.id);
          walk(n.children);
        }
      }
    };
    walk(treeNodes);
    for (const id of treeCollapsed) all.delete(id);
    return all;
  });

  function statusColor(status: string): string {
    switch (status) {
      case "A":
        return "text-success dark:text-success";
      case "D":
        return "text-danger dark:text-danger";
      case "R":
      case "C":
        return "text-info dark:text-info";
      case "U":
        return "text-warning dark:text-warning";
      default:
        return "text-warning dark:text-warning";
    }
  }

  function copyHash(): void {
    if (!detail) return;
    navigator.clipboard?.writeText(detail.commit.hash).catch(() => {});
  }

  // ---- open this commit's diff in a standalone window ----
  function openWindow(): void {
    const id = currentRepoId();
    const root = repos.active?.path;
    const h = hash;
    if (!id || !root || !h) return;
    const subject = (detail?.commit.message ?? "").split("\n")[0] || h.slice(0, 7);
    openCommitWindow({ id, root, hash: h, subject }).catch((e) => normalizeError(e));
  }

  // ---- restore this file version (snapshot-backed, undoable) ----
  function askRestore(path: string): void {
    restorePath = path;
    restoreOpen = true;
  }

  // ---- file row context menu (P9 历史右键入口) ----
  let fileMenu = $state<{ path: string; x: number; y: number } | null>(null);

  function openFileMenu(path: string, e: MouseEvent): void {
    e.preventDefault();
    e.stopPropagation();
    fileMenu = { path, x: e.clientX, y: e.clientY };
  }

  $effect(() => {
    if (!fileMenu) return;
    const ondown = (e: MouseEvent): void => {
      const panel = document.getElementById("file-row-menu");
      if (!panel || !panel.contains(e.target as Node)) fileMenu = null;
    };
    const onescape = (e: KeyboardEvent): void => {
      if (e.key === "Escape") fileMenu = null;
    };
    window.addEventListener("mousedown", ondown, true);
    window.addEventListener("keydown", onescape, true);
    return () => {
      window.removeEventListener("mousedown", ondown, true);
      window.removeEventListener("keydown", onescape, true);
    };
  });

  function fileMenuStyle(x: number, y: number): string {
    const W = 200;
    const H = 92;
    return `left:${Math.min(x, window.innerWidth - W - 8)}px;top:${Math.min(y, window.innerHeight - H - 8)}px`;
  }

  async function confirmRestore(): Promise<void> {
    const id = currentRepoId();
    const h = hash;
    if (!id || !h || !restorePath) return;
    try {
      const snapId = await git.restoreFileVersion(id, h, [restorePath]);
      showToast(
        "success",
        t("history.restoreDone", { path: restorePath }),
        t("workspace.discardUndoHint"),
        8000,
        snapId
          ? {
              label: t("workspace.undo"),
              run: () => {
                recovery.restore(id, snapId).catch((e) => normalizeError(e));
              },
            }
          : undefined,
      );
      await repos.refresh(id);
    } catch (e) {
      normalizeError(e);
    }
  }
</script>

{#snippet commitHead()}
  <!-- metadata -->
  <div class="border-b p-3">
    <div class="flex items-start justify-between gap-2">
      <h3 class="min-w-0 flex-1 text-sm leading-snug font-medium break-words">
        {detail?.commit.message}
      </h3>
      <div class="flex shrink-0 items-center gap-0.5">
        {#if !isWindow}
          <Button
            variant="ghost"
            size="icon-sm"
            title={t("refs.tagDialog.title")}
            onclick={() => {
              if (hash) requestRefAction({ kind: "newTag", target: hash });
            }}
          >
            <Tag class="size-3.5" />
          </Button>
        {/if}
        <Button
          variant="ghost"
          size="icon-sm"
          title={t("history.copyHash")}
          onclick={copyHash}
        >
          <Copy class="size-3.5" />
        </Button>
        {#if !isWindow}
          <Button
            variant="ghost"
            size="icon-sm"
            title={t("history.openInWindow")}
            onclick={openWindow}
          >
            <AppWindow class="size-3.5" />
          </Button>
        {/if}
        <Button variant="ghost" size="icon-sm" title={t("common.close")} onclick={onClose}>
          ✕
        </Button>
      </div>
    </div>
    <div
      class="mt-1 flex flex-wrap items-center gap-x-3 gap-y-0.5 text-xs text-muted-foreground"
    >
      <span>{detail?.commit.author}</span>
      <span>{detail ? new Date(detail.commit.date).toLocaleString() : ""}</span>
      <span class="font-mono">{detail?.commit.short_hash}</span>
    </div>
  </div>
{/snippet}

{#snippet filesToolbar()}
  <div class="flex items-center gap-2 border-b px-3 py-1.5">
    <span class="text-xs text-muted-foreground">
      {t("history.changedFiles", { n: detail?.files.length ?? 0 })}
    </span>
    <Button
      variant="ghost"
      size="icon-sm"
      class="ml-auto"
      title={viewMode === "list" ? t("workspace.treeView") : t("workspace.listView")}
      onclick={() => (viewMode = viewMode === "list" ? "tree" : "list")}
    >
      {#if viewMode === "list"}
        <FolderTree class="size-3.5" />
      {:else}
        <List class="size-3.5" />
      {/if}
    </Button>
  </div>
{/snippet}

{#snippet fileList()}
  {#if viewMode === "list"}
    {#each detail?.files ?? [] as f (f.path)}
      <div
        class="group flex cursor-pointer items-center gap-2 px-3 py-1 text-xs {selectedFile ===
        f.path
          ? 'bg-selection sel-accent-bar'
          : 'hover:bg-muted/60'}"
        onclick={() => (selectedFile = f.path)}
        role="button"
        tabindex="0"
        onkeydown={(e) => e.key === "Enter" && (selectedFile = f.path)}
        oncontextmenu={(e) => openFileMenu(f.path, e)}
      >
        <span
          class="w-4 shrink-0 text-center font-mono font-semibold {statusColor(f.status)}"
        >
          {f.status}
        </span>
        <span class="min-w-0 flex-1 truncate font-mono" title={f.path}>
          {#if f.orig_path}
            <span class="text-muted-foreground line-through">{f.orig_path}</span>
            → {f.path}
          {:else}
            {f.path}
          {/if}
        </span>
        {#if !isWindow}
          <button
            class="hidden shrink-0 rounded p-0.5 hover:bg-accent group-hover:block"
            title={t("history.restoreFile")}
            onclick={(e) => {
              e.stopPropagation();
              askRestore(f.path);
            }}
          >
            <History class="size-3.5" />
          </button>
        {/if}
      </div>
    {/each}
  {:else}
    <Tree
      nodes={treeNodes}
      expanded={treeExpanded}
      activeId={selectedFile ? `file:${selectedFile}` : null}
      onToggle={(node, open) => {
        treeCollapsed = open
          ? treeCollapsed.filter((id) => id !== node.id)
          : [...treeCollapsed, node.id];
      }}
      onActivate={(node) => {
        if (node.payload) selectedFile = node.payload;
      }}
    />
  {/if}
{/snippet}

{#snippet fileDiff()}
  {#if selectedFile}
    <DiffViewer
      model={diffModel}
      loading={diffLoading}
      repoId={currentRepoId()}
      ignoreWhitespace={false}
      onlineop={() => {}}
      onexpand={() => {}}
      onignorewschange={() => {}}
    />
  {:else}
    <div
      class="flex h-full items-center justify-center p-4 text-center text-sm text-muted-foreground"
    >
      <div>
        <DiffFileIcon class="mx-auto mb-2 size-6 opacity-40" />
        {t("history.selectFile")}
      </div>
    </div>
  {/if}
{/snippet}

<aside
  class="flex min-h-0 min-w-0 flex-col bg-background {isWindow ? 'flex-1' : 'shrink-0 border-l'}"
  style={isWindow ? "width: 100%" : `width: ${settings.historyDetailWidth}px`}
>
  {#if !hash}
    <div
      class="flex flex-1 items-center justify-center p-4 text-center text-sm text-muted-foreground"
    >
      {t("history.selectCommit")}
    </div>
  {:else if loading && !detail}
    <div
      class="flex flex-1 items-center justify-center text-sm text-muted-foreground"
    >
      {t("common.loading")}
    </div>
  {:else if detail}
    {#if isWindow}
      <!-- 独立窗口：左文件树 / 右差异并排（窗口宽，竖排会浪费横向空间） -->
      <div class="flex min-h-0 min-w-0 flex-1">
        <div class="flex w-[340px] shrink-0 flex-col border-r">
          {@render commitHead()}
          {@render filesToolbar()}
          <div class="min-h-0 flex-1 overflow-y-auto">{@render fileList()}</div>
        </div>
        <!-- min-w-0：差异内容自身有 min-width（contentW），不加会撑宽 flex 项，
             整个窗口横向溢出，横向滚动条落到窗口外面。 -->
        <div class="min-h-0 min-w-0 flex-1">{@render fileDiff()}</div>
      </div>
    {:else}
      {@render commitHead()}
      {@render filesToolbar()}
      <div class="max-h-[38%] min-h-[80px] overflow-y-auto border-b">
        {@render fileList()}
      </div>
      <!-- diff -->
      <div class="min-h-0 flex-1">
        {@render fileDiff()}
      </div>
    {/if}
  {/if}
</aside>

<ConfirmDialog
  bind:open={restoreOpen}
  title={t("history.restoreConfirmTitle")}
  description={t("history.restoreConfirmDesc", { path: restorePath ?? "" })}
  confirmLabel={t("history.restoreFile")}
  onconfirm={confirmRestore}
/>

<!-- 文件行右键菜单（P9：查看文件历史 / Blame） -->
{#if fileMenu}
  <div
    id="file-row-menu"
    class="fixed z-50 min-w-48 rounded-md border bg-popover p-1 text-popover-foreground shadow-md"
    transition:fade={{ duration: 100 }}
    style={fileMenuStyle(fileMenu.x, fileMenu.y)}
  >
    <button
      type="button"
      class="flex w-full items-center gap-2 rounded px-2 py-1.5 text-left text-[13px] hover:bg-accent"
      onclick={() => {
        fileView.show(fileMenu!.path, "history");
        fileMenu = null;
      }}
    >
      <History class="size-3.5" /> {t("history.ctx.fileHistory")}
    </button>
    <button
      type="button"
      class="flex w-full items-center gap-2 rounded px-2 py-1.5 text-left text-[13px] hover:bg-accent"
      onclick={() => {
        fileView.show(fileMenu!.path, "blame");
        fileMenu = null;
      }}
    >
      <TextSelect class="size-3.5" /> {t("history.ctx.fileBlame")}
    </button>
  </div>
{/if}