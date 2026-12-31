<script lang="ts">
  /**
   * 独立提交差异窗口（由 CommitDetailPanel 的「在独立窗口查看」按钮打开，
   * 见 src/lib/windows.ts）。URL 形如 /commit?id=<RepoId>&root=<路径>&hash=<sha>。
   *
   * 这个窗口只读、只关心一个不可变提交，因此不接 watcher 失效链路，也不
   * 依赖主窗口的 tabs 状态：仓库路径随参数传入，`repo_open` 幂等（已开则
   * 直接返回同一 RepoId，主窗口把仓库关掉了也能自己重新登记）。
   */
  import { onMount } from "svelte";
  import CommitDetailPanel from "$lib/components/history/CommitDetailPanel.svelte";
  import { normalizeError, repo } from "$lib/git";
  import { t } from "$lib/i18n";
  import { settings } from "$lib/stores/settings.svelte";
  import { getCurrentWindow } from "@tauri-apps/api/window";
  import LoaderCircle from "@lucide/svelte/icons/loader-circle";
  import CircleAlert from "@lucide/svelte/icons/circle-alert";

  const params = new URLSearchParams(window.location.search);
  const hash = params.get("hash") ?? "";
  const root = params.get("root") ?? "";

  let repoId = $state<string | null>(null);
  let failed = $state(false);

  // 字典是懒加载的（i18n.svelte.ts），`t()` 只在 locale 变化时重渲染；
  // 主窗口靠 settings.ready 门禁避免闪出裸 key，这里同理。
  const ready = $derived(settings.ready && repoId !== null);

  onMount(() => {
    if (!hash || !root) {
      failed = true;
      return;
    }
    repo
      .open(root)
      .then(([id]) => {
        repoId = id;
      })
      .catch((e) => {
        normalizeError(e);
        failed = true;
      });
  });

  function closeWindow(): void {
    void getCurrentWindow().close();
  }
</script>

<div class="flex h-screen w-screen flex-col overflow-hidden bg-background">
  {#if failed}
    <div
      class="flex flex-1 flex-col items-center justify-center gap-2 p-6 text-center text-sm text-muted-foreground"
    >
      <CircleAlert class="size-6 opacity-40" />
      {t("history.diffWindowInvalid")}
    </div>
  {:else if ready}
    <CommitDetailPanel
      {hash}
      repoId={repoId}
      variant="window"
      onClose={closeWindow}
    />
  {:else}
    <div class="flex flex-1 items-center justify-center text-muted-foreground">
      <LoaderCircle class="size-5 animate-spin" />
    </div>
  {/if}
</div>