<script lang="ts">
  /**
   * 本仓命令日志（诊断）：该仓库最近执行过的 git 子进程。
   *
   * 数据源是 Rust 侧进程内环形缓冲（core/oplog.rs，按 RepoId 分桶），
   * 不是磁盘上的 ibexgit.log：文件日志全应用交错，且命令行那行只在
   * debug 级出现（release 默认 info），既不能按仓库过滤、也不保证有内容。
   *
   * 模态对话框 → 本窗口操作被挡住，但仍会重取两次：打开时一次，之后打开
   * 期间每 2 s 一次（外部终端 / 其他工具的改动会带来 watcher → status 重读，
   * 那正是"应用为什么没看到我刚才的操作"要看的东西）。这一次 IPC 只读进程内
   * 内存、不起 git 子进程，而且只在面板开着的时候花。
   */
  import * as Dialog from "$lib/components/ui/dialog";
  import { Button } from "$lib/components/ui/button";
  import { EmptyState } from "$lib/components/ui/empty-state";
  import { t } from "$lib/i18n";
  import { normalizeError, oplog, type OpLogEntry } from "$lib/git";
  import { repos } from "$lib/stores/repos.svelte";
  import { appDialogs } from "$lib/stores/appdialogs.svelte";
  import { copyText } from "$lib/clipboard";
  import { showToast } from "$lib/stores/toast";
  import ChevronDown from "@lucide/svelte/icons/chevron-down";
  import ClipboardCopy from "@lucide/svelte/icons/clipboard-copy";
  import Eraser from "@lucide/svelte/icons/eraser";
  import RefreshCw from "@lucide/svelte/icons/refresh-cw";
  import SquareTerminal from "@lucide/svelte/icons/square-terminal";

  const isOpen = $derived(appDialogs.opLogOpen);
  const repo = $derived(repos.active);

  let entries = $state<OpLogEntry[]>([]);
  let loading = $state(false);
  /** 展开的行（按 seq）；只留一个——诊断时看的就是"那一条"。 */
  let expanded = $state<number | null>(null);

  async function load(): Promise<void> {
    const id = repo?.id;
    if (!id) {
      entries = [];
      return;
    }
    loading = true;
    try {
      entries = await oplog.list(id);
    } catch (raw) {
      normalizeError(raw);
    } finally {
      loading = false;
    }
  }

  async function clear(): Promise<void> {
    const id = repo?.id;
    if (!id) return;
    try {
      await oplog.clear(id);
      entries = [];
      expanded = null;
      showToast("success", t("oplog.cleared"));
    } catch (raw) {
      normalizeError(raw);
    }
  }

  // 打开时立即取一次，之后每 2 s 一次（关掉即停）。只读进程内缓冲、不起
  // git 子进程，换来的是"应用背着你做了什么"能自己浮上来。
  $effect(() => {
    if (!isOpen) return;
    void load();
    const timer = setInterval(() => {
      if (!loading) void load();
    }, 2000);
    return () => clearInterval(timer);
  });

  /** 到毫秒：同一次动作会在同一秒内发好几条命令（看图里就是这么回事），
   *  只到秒的话时间列等于没有信息，也看不出突发结构。 */
  function stamp(ms: number | null): string {
    const d = new Date(ms ?? 0);
    const p = (n: number, w = 2): string => String(n).padStart(w, "0");
    return `${p(d.getHours())}:${p(d.getMinutes())}:${p(d.getSeconds())}.${p(d.getMilliseconds(), 3)}`;
  }

  /** 退出码非 0（含被取消/超时的 null）都算失败。 */
  function failed(e: OpLogEntry): boolean {
    return e.exit !== 0;
  }

  function exitText(e: OpLogEntry): string {
    return e.exit === null ? t("oplog.exitNone") : t("oplog.exitCode", { code: e.exit });
  }

  /** 复制成能直接贴进 issue 的纯文本（最旧在前，与终端时间顺序一致）。 */
  function asText(): string {
    return [...entries]
      .reverse()
      .map((e) => {
        const head = `[${stamp(e.at_ms)}] git ${e.command} (${exitText(e)}, ${Math.round(e.duration_ms ?? 0)} ms)`;
        return e.stderr ? `${head}\n    ${e.stderr}` : head;
      })
      .join("\n");
  }
</script>

<Dialog.Root bind:open={appDialogs.opLogOpen}>
  <Dialog.Content class="max-w-[calc(100%-2rem)] sm:max-w-3xl">
    <Dialog.Header>
      <Dialog.Title class="flex items-center gap-2">
        <SquareTerminal class="size-4 shrink-0 text-muted-foreground" />
        <span>{t("oplog.title")}</span>
        {#if repo}
          <span class="truncate text-sm font-normal text-muted-foreground">· {repo.name}</span>
        {/if}
      </Dialog.Title>
      <Dialog.Description>
        {repo ? t("oplog.count", { n: entries.length }) : t("oplog.desc")}
      </Dialog.Description>
    </Dialog.Header>

    {#if entries.length === 0}
      <EmptyState
        icon={SquareTerminal}
        title={loading ? t("common.loading") : t("oplog.empty")}
        hint={t("oplog.emptyHint")}
        compact
      />
    {:else}
      <div class="max-h-[55vh] overflow-y-auto rounded-md border">
        {#each entries as e, i (e.seq ?? i)}
          {@const seq = e.seq ?? i}
          <div class="border-b last:border-b-0">
            <button
              type="button"
              class="flex w-full items-start gap-2 px-2 py-1.5 text-left hover:bg-muted/50"
              aria-expanded={expanded === seq}
              onclick={() => (expanded = expanded === seq ? null : seq)}
            >
              <ChevronDown
                class={`mt-0.5 size-3.5 shrink-0 text-muted-foreground ${
                  expanded === seq ? "" : "-rotate-90"
                }`}
              />
              <span class="shrink-0 pt-0.5 font-mono text-[11px] text-muted-foreground"
                >{stamp(e.at_ms)}</span
              >
              <span
                class={`min-w-0 flex-1 truncate font-mono text-xs ${
                  failed(e) ? "text-destructive" : ""
                }`}
                title={`git ${e.command}`}>git {e.command}</span
              >
              <span class="shrink-0 pt-0.5 font-mono text-[11px] text-muted-foreground tabular-nums"
                >{Math.round(e.duration_ms ?? 0)} ms</span
              >
            </button>
            {#if expanded === seq}
              <div class="space-y-1 px-2 pb-2 pl-7 text-[11px] text-muted-foreground">
                <!-- 完整命令行：列表里是单行截断，而 `refs/heads/` 与
                     `refs/remotes/` 两条 for-each-ref 的差异恰好在截断处之外，
                     展开才分得清是哪条（也能直接复制去终端重现）。 -->
                <pre
                  class="max-h-40 overflow-auto rounded border bg-muted/40 px-2 py-1 font-mono text-[11px] break-all whitespace-pre-wrap">git {e.command}</pre
                >
                <div class="flex flex-wrap gap-x-3 gap-y-1 font-mono">
                  <span class={failed(e) ? "text-destructive" : ""}>{exitText(e)}</span>
                  <span>{t("oplog.spawn", { ms: Math.round(e.spawn_ms ?? 0) })}</span>
                  <span>{t("oplog.stdout", { b: e.stdout_bytes })}</span>
                </div>
                {#if e.stderr}
                  <pre
                    class="max-h-40 overflow-auto rounded border bg-muted/40 px-2 py-1 font-mono text-[11px] whitespace-pre-wrap">{e.stderr}</pre>
                {/if}
              </div>
            {/if}
          </div>
        {/each}
      </div>
    {/if}

    <Dialog.Footer>
      <Button
        variant="ghost"
        size="sm"
        disabled={entries.length === 0}
        onclick={() => void clear()}
      >
        <Eraser /> {t("oplog.clear")}
      </Button>
      <Button
        variant="ghost"
        size="sm"
        disabled={entries.length === 0}
        onclick={() => void copyText(asText(), "oplog.copied")}
      >
        <ClipboardCopy /> {t("oplog.copy")}
      </Button>
      <Button variant="ghost" size="sm" onclick={() => void load()}>
        <RefreshCw /> {t("oplog.refresh")}
      </Button>
      <Button variant="outline" size="sm" onclick={() => (appDialogs.opLogOpen = false)}>
        {t("common.close")}
      </Button>
    </Dialog.Footer>
  </Dialog.Content>
</Dialog.Root>
