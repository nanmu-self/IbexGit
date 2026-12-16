<script lang="ts">
  import { browser } from "$app/environment";
  import { fade, fly } from "svelte/transition";
  import { Button } from "$lib/components/ui/button";
  import { Input } from "$lib/components/ui/input";
  import { t } from "$lib/i18n";
  import { repos } from "$lib/stores/repos.svelte";
  import { pickRepo } from "$lib/repo-picker";
  import { netDialogs } from "$lib/stores/netdialogs.svelte";
  import FolderOpen from "@lucide/svelte/icons/folder-open";
  import CloudDownload from "@lucide/svelte/icons/cloud-download";
  import FilePlus from "@lucide/svelte/icons/file-plus";
  import Folder from "@lucide/svelte/icons/folder";
  import Search from "@lucide/svelte/icons/search";
  import X from "@lucide/svelte/icons/x";

  const reduceMotion =
    browser && window.matchMedia("(prefers-reduced-motion: reduce)").matches;
  const itemIn = { y: 6, duration: reduceMotion ? 0 : 140 };
  const emptyIn = { duration: reduceMotion ? 0 : 140 };

  let query = $state("");
  const filteredRecents = $derived.by(() => {
    const q = query.trim().toLowerCase();
    if (!q) return repos.recent;
    return repos.recent.filter(
      (r) =>
        r.name.toLowerCase().includes(q) ||
        r.path.toLowerCase().includes(q) ||
        (repos.groupName(repos.groupOf(r.path)) ?? "").toLowerCase().includes(q),
    );
  });

  // Fixed row height + a container sized from the *total* recent count (not the
  // filtered count): filtering swaps items inside a stable box, so the centered
  // welcome column never jumps vertically while typing.
  const ROW_H = 54;
  const listHeight = $derived(
    `min(${Math.min(Math.max(repos.recent.length, 1), 6) * ROW_H + 2}px, 42vh)`,
  );
</script>

<!-- Column flex + my-auto on the child: vertically centered while content fits,
     top-aligned and fully scrollable once it grows (items-center on the scroll
     container clips the top half unreachably when the recents list is long). -->
<div class="flex min-h-0 flex-1 flex-col overflow-y-auto p-8 animate-in fade-in slide-in-from-bottom-1 duration-150">
  <div class="my-auto mx-auto w-full max-w-md space-y-8">
    <div class="welcome-enter space-y-2 text-center">
      <div class="flex  place-items-center justify-center"> <img data-tauri-drag-region src="/logo.svg" alt="" draggable="false" class="size-20" /></div>

      <h1 class="text-xl font-semibold">{t("welcome.title")}</h1>
      <p class="text-sm text-muted-foreground">{t("welcome.subtitle")}</p>
    </div>

    <div class="welcome-enter space-y-3">
      <Button class="h-11 w-full text-sm" onclick={pickRepo}>
        <FolderOpen class="size-4" />
        {t("welcome.open")}
      </Button>
      <div class="grid grid-cols-2 gap-3">
        <Button
          variant="outline"
          class="h-11 text-sm"
          onclick={() => netDialogs.openClone()}
        >
          <CloudDownload class="size-4" />
          {t("welcome.clone")}
        </Button>
        <Button
          variant="outline"
          class="h-11 text-sm"
          onclick={() => netDialogs.openNewRepo()}
        >
          <FilePlus class="size-4" />
          {t("welcome.new")}
        </Button>
      </div>
    </div>

    <div class="welcome-enter">
      <div class="mb-2 text-xs font-medium tracking-wide text-muted-foreground uppercase">
        {t("welcome.recent")}
      </div>
      {#if repos.recent.length === 0}
        <div class="rounded-lg border border-dashed p-4 text-center text-xs text-muted-foreground">
          {t("welcome.recentEmpty")}
        </div>
      {:else}
        <div class="relative mb-2">
          <Search
            class="pointer-events-none absolute top-1/2 left-2.5 size-3.5 -translate-y-1/2 text-muted-foreground"
          />
          <Input
            bind:value={query}
            placeholder={t("welcome.recentSearch")}
            class="h-8 pr-8 pl-8 text-[13px]"
            aria-label={t("welcome.recentSearch")}
            onkeydown={(e) => {
              if (e.key === "Escape" && query) {
                e.preventDefault();
                query = "";
              }
            }}
          />
          {#if query}
            <button
              type="button"
              class="absolute top-1/2 right-2 -translate-y-1/2 rounded p-0.5 text-muted-foreground hover:bg-muted hover:text-foreground"
              onclick={() => (query = "")}
              title={t("welcome.recentClear")}
              aria-label={t("welcome.recentClear")}
            >
              <X class="size-3.5" />
            </button>
          {/if}
        </div>
        <!-- Stable height: sized from the total recents, so typing in the
             search box never resizes the column or shifts the centered page. -->
        <div
          class="overflow-hidden rounded-lg border"
          style="height: {listHeight}"
        >
          {#if filteredRecents.length === 0}
            <div
              class="flex h-full items-center justify-center px-4 text-center text-xs text-muted-foreground"
              in:fade={emptyIn}
            >
              {t("welcome.recentNoMatch", { query: query.trim() })}
            </div>
          {:else}
            <ul class="h-full divide-y overflow-y-auto overscroll-contain">
              {#each filteredRecents as r (r.path)}
                <li
                  class="h-[54px]"
                  in:fly={itemIn}
                >
                  <div
                    class="group flex h-full cursor-pointer items-center gap-2.5 px-3 hover:bg-accent/50"
                    role="button"
                    tabindex="0"
                    onclick={() => repos.openPath(r.path)}
                    onkeydown={(e) => {
                      if (e.key === "Enter") void repos.openPath(r.path);
                    }}
                  >
                    <Folder class="size-4 shrink-0 text-muted-foreground" />
                    <div class="min-w-0 flex-1">
                      <div class="flex items-center gap-1.5">
                        <span class="truncate text-sm">{r.name}</span>
                        {#if repos.groupName(repos.groupOf(r.path))}
                          <span
                            class="shrink-0 rounded border px-1 py-px text-[10px] leading-none text-muted-foreground"
                            title={repos.groupName(repos.groupOf(r.path)) ?? ""}
                          >
                            {repos.groupName(repos.groupOf(r.path))}
                          </span>
                        {/if}
                      </div>
                      <div class="truncate text-[11px] text-muted-foreground">{r.path}</div>
                    </div>
                    <button
                      type="button"
                      class="rounded p-1 text-muted-foreground/50 opacity-0 transition-opacity hover:bg-muted hover:text-foreground group-hover:opacity-100"
                      onclick={(e) => {
                        e.stopPropagation();
                        void repos.forgetRecent(r.path);
                      }}
                      title={t("tabs.close")}
                    >
                      <X class="size-3.5" />
                    </button>
                  </div>
                </li>
              {/each}
            </ul>
          {/if}
        </div>
      {/if}
    </div>

    <p class="welcome-enter text-center text-[11px] text-muted-foreground/70">{
      t("welcome.dragHint")
    }</p>
  </div>
</div>

<style>
  /* First-impression entrance (rare surface): blocks rise 8px and fade in,
   * 250ms each, staggered 40ms (total < 400ms). Reduced motion → 80ms. */
  .welcome-enter {
    transition:
      opacity 250ms ease-out,
      transform 250ms ease-out;
  }
  .welcome-enter:nth-child(2) {
    transition-delay: 40ms;
  }
  .welcome-enter:nth-child(3) {
    transition-delay: 80ms;
  }
  .welcome-enter:nth-child(4) {
    transition-delay: 120ms;
  }
  @starting-style {
    .welcome-enter {
      opacity: 0;
      transform: translateY(8px);
    }
  }
  @media (prefers-reduced-motion: reduce) {
    .welcome-enter {
      transition-duration: 80ms;
      transition-delay: 0ms;
    }
  }
</style>
