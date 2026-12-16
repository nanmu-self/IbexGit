<script lang="ts">
  import { tick, untrack } from "svelte";
  import { Button } from "$lib/components/ui/button";
  import { Checkbox } from "$lib/components/ui/checkbox";
  import { Input } from "$lib/components/ui/input";
  import { t } from "$lib/i18n";
  import GitCommitHorizontal from "@lucide/svelte/icons/git-commit-horizontal";
  import Plus from "@lucide/svelte/icons/plus";
  import X from "@lucide/svelte/icons/x";
  import Users from "@lucide/svelte/icons/users";
  import CommitMessagePanel from "$lib/components/ai/CommitMessagePanel.svelte";

  let {
    repoId = null,
    stagedCount,
    repoReady,
    busy = false,
    mode = "normal",
    /** Resolved `commit.template` (P10 提交辅助）；per repo, prefills once. */
    template = null,
    oncommit,
    onamend = null,
  }: {
    /** Active repository; the editor keeps one draft per repo. */
    repoId?: string | null;
    stagedCount: number;
    repoReady: boolean;
    busy?: boolean;
    /** P8: normal | merge | cherry_pick | revert (operation commit). */
    mode?: "normal" | "merge" | "cherry_pick" | "revert";
    template?: { repoId: string; content: string } | null;
    oncommit: (message: string, amend: boolean, noVerify: boolean, andPush: boolean) => Promise<void>;
    /** Called when Amend is checked; resolves to the HEAD message (or null). */
    onamend?: (() => Promise<string | null>) | null;
  } = $props();

  let subject = $state("");
  let description = $state("");
  let amend = $state(false);
  let noVerify = $state(false);
  let andPush = $state(false);
  let submitting = $state(false);
  // ---- P10 提交辅助：Co-authored-by 尾注 ----
  let coAuthors = $state<string[]>([]);
  let trailerInput = $state("");
  let trailerOpen = $state(false);

  // The workspace view is shared across repo tabs, so this component would
  // otherwise carry the typed message into whichever repo is opened next.
  // Keep an in-memory draft per repo: switching tabs swaps the editor content,
  // switching back restores it (committing clears the draft).
  interface Draft {
    subject: string;
    description: string;
    amend: boolean;
    noVerify: boolean;
    andPush: boolean;
    coAuthors: string[];
    trailerInput: string;
    trailerOpen: boolean;
  }
  const drafts = new Map<string, Draft>();
  let activeRepoId: string | null = null;
  $effect(() => {
    const id = repoId;
    if (id === activeRepoId) return;
    untrack(() => {
      if (activeRepoId !== null) {
        drafts.set(activeRepoId, {
          subject,
          description,
          amend,
          noVerify,
          andPush,
          coAuthors: [...coAuthors],
          trailerInput,
          trailerOpen,
        });
      }
      activeRepoId = id;
      const d = id !== null ? drafts.get(id) : undefined;
      subject = d?.subject ?? "";
      description = d?.description ?? "";
      amend = d?.amend ?? false;
      noVerify = d?.noVerify ?? false;
      andPush = d?.andPush ?? false;
      coAuthors = d ? [...d.coAuthors] : [];
      trailerInput = d?.trailerInput ?? "";
      trailerOpen = d?.trailerOpen ?? false;
    });
  });

  const canCommit = $derived(
    repoReady && !busy && !submitting && subject.trim().length > 0 && (stagedCount > 0 || amend)
  );
  /** Why the commit button is disabled, for the button's tooltip.
   *  Transient states (busy/submitting) show no hint — the real reason is
   *  the in-flight operation, not a missing message or staging. */
  const disabledHint = $derived(
    !repoReady || busy || submitting
      ? undefined
      : subject.trim().length === 0
        ? t("commit.needsMessage")
        : stagedCount === 0 && !amend
          ? t("commit.needsStaged")
          : undefined,
  );

  // Checking Amend loads the HEAD message into the editor (PLAN P3), but
  // never clobbers a message the user already typed, and ignores a load
  // that resolves after Amend was unchecked again (late-promise race).
  $effect(() => {
    if (amend && onamend) {
      onamend().then((msg) => {
        if (!amend) return;
        if (msg !== null && msg !== undefined && subject.trim() === "") loadMessage(msg);
      });
    }
  });

  /** Split a full commit message into subject + description (Amend load). */
  export function loadMessage(full: string | null): void {
    if (full === null) return;
    const trimmed = full.trimEnd();
    const nl = trimmed.indexOf("\n");
    if (nl === -1) {
      subject = trimmed;
      description = "";
    } else {
      subject = trimmed.slice(0, nl);
      description = trimmed.slice(nl + 1).replace(/^\n+/, "").trimEnd();
    }
  }

  // P10: prefill the commit template when the editor is still untouched.
  // Once per repo (switching repos refills only a repo with no draft yet;
  // committing does not refill).
  const templateSeeded = new Set<string>();
  $effect(() => {
    if (!template || templateSeeded.has(template.repoId)) return;
    untrack(() => {
      templateSeeded.add(template.repoId);
      if (subject.trim() === "" && !amend) loadMessage(template.content);
    });
  });

  function reset(): void {
    if (activeRepoId !== null) drafts.delete(activeRepoId);
    subject = "";
    description = "";
    amend = false;
    noVerify = false;
    andPush = false;
    coAuthors = [];
    trailerInput = "";
    trailerOpen = false;
  }

  function addCoAuthor(): void {
    const v = trailerInput.trim();
    if (!v) return;
    trailerInput = "";
    if (!coAuthors.includes(v)) coAuthors = [...coAuthors, v];
  }

  function removeCoAuthor(c: string): void {
    coAuthors = coAuthors.filter((x) => x !== c);
  }

  async function submit(): Promise<void> {
    if (!canCommit) return;
    submitting = true;
    try {
      const desc = description.trim();
      const trailers = coAuthors.map((c) => `Co-authored-by: ${c}`);
      let message = desc ? `${subject.trim()}\n\n${desc}` : subject.trim();
      if (trailers.length > 0) message += `\n\n${trailers.join("\n")}`;
      await oncommit(message, amend, noVerify, andPush);
      reset();
    } finally {
      submitting = false;
    }
  }

  function onkeydown(e: KeyboardEvent): void {
    if (e.key === "Enter" && (e.ctrlKey || e.metaKey)) {
      e.preventDefault();
      void submit();
    }
  }

  // ---- P10 提交规范辅助：50/72 提示 ----
  const subjectLen = $derived(subject.length);
  const subjectOver = $derived(subjectLen > 50);
  const bodyOver = $derived(
    description.split("\n").some((l) => l.length > 72),
  );

  // Description auto-grows with its content (up to DESC_MAX, then scrolls)
  // instead of a fixed 2-row box or a manual drag handle — the panel's own
  // height is adjusted by dragging the border above the subject.
  const DESC_MAX = 220;
  let descEl = $state<HTMLTextAreaElement | null>(null);
  $effect(() => {
    const el = descEl;
    void description;
    if (!el) return;
    // Measure after the bound value has been written to the DOM: when the
    // message is set programmatically (AI insert, amend, draft restore) the
    // textarea still holds the previous text at effect time, so reading
    // scrollHeight right here would size the box for stale content.
    void tick().then(() => {
      if (!el.isConnected) return;
      el.style.height = "auto";
      const full = el.scrollHeight;
      el.style.height = `${Math.min(full, DESC_MAX)}px`;
      el.style.overflowY = full > DESC_MAX ? "auto" : "hidden";
    });
  });

  /** P11: AI 生成的完整消息 → 拆入摘要/详情（插入后可继续编辑）。 */
  function insertAiMessage(full: string): void {
    loadMessage(full);
  }
</script>

<div class="flex flex-1 flex-col space-y-2 bg-background p-2.5">
  {#if mode !== "normal"}
    <div class="text-xs text-warning dark:text-warning">
      {t(`conflict.commitHint.${mode}`)}
    </div>
  {/if}
  <div class="relative">
    <Input
      placeholder={t("commit.subject")}
      bind:value={subject}
      disabled={!repoReady}
      class="h-8 text-[13px] {subjectOver ? 'border-warning/60 pr-12' : 'pr-12'}"
      {onkeydown}
    />
    {#if subjectLen > 0}
      <span
        class="absolute top-1/2 right-2 -translate-y-1/2 text-[10px] tabular-nums {subjectOver
          ? 'font-medium text-warning dark:text-warning'
          : 'text-muted-foreground'}"
        title={t("commit.subjectLenHint")}
      >
        {subjectLen}/50
      </span>
    {/if}
  </div>
  <textarea
    bind:this={descEl}
    rows={2}
    placeholder={t("commit.description")}
    bind:value={description}
    disabled={!repoReady}
    {onkeydown}
    class="min-h-14 w-full resize-none overflow-y-hidden rounded-md border border-input bg-transparent px-3 py-2 text-[13px] placeholder:text-muted-foreground focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring disabled:opacity-60"
  ></textarea>

  <!-- P10: 50/72 + trailers row -->
  <div class="flex flex-wrap items-center gap-x-3 gap-y-1 text-xs text-muted-foreground">
    {#if subjectOver}
      <span class="text-warning dark:text-warning">{t("commit.subjectOver50")}</span>
    {/if}
    {#if bodyOver}
      <span class="text-warning dark:text-warning">{t("commit.bodyOver72")}</span>
    {/if}
    {#if mode === "normal"}
      <button
        type="button"
        class="flex items-center gap-1 rounded px-1 py-0.5 hover:bg-accent hover:text-foreground"
        onclick={() => (trailerOpen = !trailerOpen)}
        title={t("commit.trailersTitle")}
      >
        <Users class="size-3" />
        {t("commit.trailers")}
      </button>
      {#if repoReady}
        <CommitMessagePanel {stagedCount} oninsert={insertAiMessage} />
      {/if}
    {/if}
    <div class="ml-auto flex items-center gap-4">
      {#if mode === "normal"}
        <label class="flex items-center gap-1.5">
          <Checkbox bind:checked={amend} disabled={!repoReady} />
          {t("commit.amend")}
        </label>
      {/if}
      <label class="flex items-center gap-1.5">
        <Checkbox bind:checked={noVerify} disabled={!repoReady} />
        {t("commit.noVerify")}
      </label>
      {#if mode === "normal"}
        <label class="flex items-center gap-1.5">
          <Checkbox bind:checked={andPush} disabled={!repoReady} />
          {t("commit.andPush")}
        </label>
      {/if}
    </div>
  </div>

  {#if trailerOpen}
    <div class="space-y-1.5 rounded-md border bg-muted/30 p-2">
      <div class="flex gap-1.5">
        <Input
          bind:value={trailerInput}
          placeholder={t("commit.trailerPlaceholder")}
          class="h-7 font-mono text-[12px]"
          onkeydown={(e) => {
            if (e.key === "Enter") {
              e.preventDefault();
              addCoAuthor();
            }
          }}
        />
        <Button type="button" variant="outline" size="icon-sm" onclick={addCoAuthor} title={t("commit.trailerAdd")}>
          <Plus class="size-3.5" />
        </Button>
      </div>
      {#if coAuthors.length > 0}
        <div class="flex flex-wrap gap-1">
          {#each coAuthors as c (c)}
            <span class="flex items-center gap-1 rounded bg-muted px-1.5 py-0.5 font-mono text-[11px]">
              {c}
              <button
                type="button"
                class="text-muted-foreground hover:text-foreground"
                onclick={() => removeCoAuthor(c)}
                aria-label={t("commit.trailerRemove")}
              >
                <X class="size-3" />
              </button>
            </span>
          {/each}
        </div>
      {/if}
      <p class="text-[11px] text-muted-foreground">{t("commit.trailerHint")}</p>
    </div>
  {/if}

  <div class="flex items-center">
    <Button
      class="ml-auto h-8 min-w-36 text-xs"
      disabled={!canCommit}
      title={disabledHint}
      onclick={submit}
    >
      <GitCommitHorizontal class="size-3.5" data-icon="inline-start" />
      {mode === "merge"
        ? t("conflict.commitButton.merge")
        : mode === "cherry_pick"
          ? t("conflict.commitButton.cherry_pick")
          : mode === "revert"
            ? t("conflict.commitButton.revert")
            : amend
              ? t("commit.amendButton")
              : stagedCount > 0
                ? t("commit.buttonN", { n: stagedCount })
                : t("commit.button")}
    </Button>
  </div>
</div>
