<script lang="ts">
  // Interactive rebase (P12): pick/squash/fixup/drop per commit over
  // `<upstream>..HEAD`. Rows are shown oldest-first — the order the todo file
  // executes in — so "squash into the commit above" reads the same as in git.
  import * as Dialog from "$lib/components/ui/dialog";
  import { Button } from "$lib/components/ui/button";
  import { t } from "$lib/i18n";
  import { git, normalizeError, type RebaseTodoItem } from "$lib/git";
  import { conflictEntered } from "$lib/stores/netops.svelte";
  import { showToast } from "$lib/stores/toast";
  import LoaderCircle from "@lucide/svelte/icons/loader-circle";

  let {
    open = $bindable(false),
    repoId,
    upstream = "",
    ondone,
  }: {
    open?: boolean;
    repoId: string | null;
    upstream?: string;
    ondone?: () => void;
  } = $props();

  type Action = "pick" | "squash" | "fixup" | "drop";
  const ACTIONS: Action[] = ["pick", "squash", "fixup", "drop"];

  let rows = $state<{ hash: string; short: string; subject: string; action: Action }[]>([]);
  let loading = $state(false);
  let busy = $state(false);
  let error = $state<string | null>(null);

  /** Monotonic token — a stale load must not overwrite a newer one. */
  let loadSeq = 0;

  $effect(() => {
    if (!open) return;
    void load();
  });

  async function load(): Promise<void> {
    const id = repoId;
    const up = upstream;
    if (!id || !up) return;
    const seq = ++loadSeq;
    loading = true;
    error = null;
    rows = [];
    try {
      const commits = await git.revList(id, `${up}..HEAD`, 200, 0);
      if (seq !== loadSeq) return;
      // rev-list is newest-first; the todo runs oldest-first.
      rows = commits
        .slice()
        .reverse()
        .map((c) => ({
          hash: c.hash,
          short: c.short_hash,
          subject: c.message.split("\n")[0] ?? "",
          action: "pick" as Action,
        }));
    } catch (e) {
      if (seq === loadSeq) normalizeError(e);
    } finally {
      if (seq === loadSeq) loading = false;
    }
  }

  const kept = $derived(rows.filter((r) => r.action !== "drop").length);

  async function run(): Promise<void> {
    const id = repoId;
    if (!id || busy) return;
    if (kept === 0) {
      error = t("refs.interactiveRebase.allDropped");
      return;
    }
    busy = true;
    error = null;
    const todo: RebaseTodoItem[] = rows.map((r) => ({ action: r.action, hash: r.hash }));
    try {
      await git.interactiveRebase(id, upstream, todo);
      showToast("success", t("refs.interactiveRebase.done"));
      open = false;
      ondone?.();
    } catch (e) {
      // A conflict leaves the rebase in progress; the P8 banner owns it from
      // here, so closing the dialog is the right move — not an error toast.
      if (await conflictEntered(id)) {
        open = false;
        ondone?.();
      } else {
        normalizeError(e);
      }
    } finally {
      busy = false;
    }
  }
</script>

<Dialog.Root bind:open>
  <Dialog.Content class="sm:max-w-2xl">
    <Dialog.Header>
      <Dialog.Title>{t("refs.interactiveRebase.title")}</Dialog.Title>
      <Dialog.Description>
        {t("refs.interactiveRebase.desc", { upstream })}
      </Dialog.Description>
    </Dialog.Header>

    {#if loading}
      <div class="flex items-center gap-2 py-6 text-xs text-muted-foreground">
        <LoaderCircle class="size-4 animate-spin" /> {t("common.loading")}
      </div>
    {:else if rows.length === 0}
      <p class="py-6 text-xs text-muted-foreground">{t("refs.interactiveRebase.empty")}</p>
    {:else}
      <div class="max-h-[50vh] overflow-auto rounded-md border">
        <ul class="divide-y">
          {#each rows as row (row.hash)}
            <li class="flex items-center gap-2 px-2 py-1.5">
              <select
                class="h-7 w-24 shrink-0 rounded-md border bg-background px-1 text-xs"
                bind:value={row.action}
                aria-label={t("refs.interactiveRebase.action")}
              >
                {#each ACTIONS as a (a)}
                  <option value={a}>{t(`refs.interactiveRebase.action.${a}`)}</option>
                {/each}
              </select>
              <span class="w-14 shrink-0 font-mono text-[11px] text-muted-foreground">
                {row.short}
              </span>
              <span class="min-w-0 flex-1 truncate text-xs" class:text-muted-foreground={row.action === "drop"}>
                {row.subject}
              </span>
            </li>
          {/each}
        </ul>
      </div>
      <p class="mt-2 text-[11px] text-muted-foreground">
        {t("refs.interactiveRebase.hint", { n: rows.length })}
      </p>
    {/if}

    {#if error}
      <p class="mt-2 text-xs text-destructive">{error}</p>
    {/if}

    <Dialog.Footer>
      <Button type="button" variant="ghost" size="sm" onclick={() => (open = false)}>
        {t("common.cancel")}
      </Button>
      <Button
        type="button"
        size="sm"
        disabled={busy || loading || rows.length === 0}
        onclick={() => void run()}
      >
        {t("refs.interactiveRebase.run")}
      </Button>
    </Dialog.Footer>
  </Dialog.Content>
</Dialog.Root>
