<script lang="ts">
  import "../app.css";
  import ToastHost from "$lib/components/ui/toast/ToastHost.svelte";
  import CommandPalette from "$lib/components/palette/CommandPalette.svelte";
  import SettingsDialog from "$lib/components/settings/SettingsDialog.svelte";
import RepoSettingsDialog from "$lib/components/settings/RepoSettingsDialog.svelte";
  import OpLogDialog from "$lib/components/diagnostics/OpLogDialog.svelte";
  import { settings } from "$lib/stores/settings.svelte";
import { appDialogs } from "$lib/stores/appdialogs.svelte";
  import { repos } from "$lib/stores/repos.svelte";
  import { initKeyboard } from "$lib/keyboard";
  import { installFrontendLogging } from "$lib/logging";
  import { t } from "$lib/i18n";
  import { getCurrentWebview } from "@tauri-apps/api/webview";
  import { getCurrentWindow } from "@tauri-apps/api/window";
  import { commands } from "$lib/git/bindings";
  import UpdateDialog from "$lib/components/updater/UpdateDialog.svelte";
  import { updater } from "$lib/updater/useAppUpdater.svelte";

  let { children } = $props();
  let dragOver = $state(false);

  // 独立窗口（提交差异等）复用同一套 layout：主题/字体/日志/Toast 都要，
  // 但更新检查、全局快捷键、仓库事件与拖放打开都属于主窗口职责，
  // 多窗口重复注册只会制造重复的更新弹窗和错位的快捷键响应。
  const isMainWindow = getCurrentWindow().label === "main";

  // Settings store init (idempotent) — gates session restore in +page.svelte.
  $effect(() => {
    void settings.init();
  });

  // 自动更新（docs/auto-update-plan.md）：幂等；生产环境延迟静默检查。
  $effect(() => {
    if (isMainWindow) updater.init();
  });

  // Global keyboard dispatcher (keymap single source, PLAN §4.9).
  $effect(() => {
    if (!isMainWindow) return;
    return initKeyboard();
  });

  // 前端错误捕获 → 文件日志（幂等，见 src/lib/logging.ts）。
  $effect(() => installFrontendLogging());

  // Theme: resolve 'system' against the OS preference.
  $effect(() => {
    const mode = settings.theme;
    const mq = window.matchMedia("(prefers-color-scheme: dark)");
    const root = document.documentElement;
    let hasApplied = false;   // 首次加载不加过渡，避免闪白
    const apply = () => {
      const dark = mode === "dark" || (mode === "system" && mq.matches);
      if (!hasApplied) {
        root.classList.toggle("dark", dark);
        hasApplied = true;
      } else {
        root.classList.add("theme-anim");
        root.classList.toggle("dark", dark);
        setTimeout(() => root.classList.remove("theme-anim"), 260);
      }
    };
    apply();
    mq.addEventListener("change", apply);
    return () => mq.removeEventListener("change", apply);
  });

  // System accent color: selection highlights follow the OS accent color
  // (Windows 个性化→颜色 / macOS 系统设置) when enabled, otherwise keep
  // the theme blue. Re-fetched on window focus — the OS may change it
  // while the app is running.
  $effect(() => {
    const root = document.documentElement;
    const apply = (color: string | null): void => {
      if (color) root.style.setProperty("--sys-accent", color);
      else root.style.removeProperty("--sys-accent");
    };
    if (settings.accentSource !== "system") {
      apply(null);
      return;
    }
    let cancelled = false;
    const refresh = (): void => {
      if (cancelled) return;
      commands
        .appSystemAccentColor()
        .then((c) => apply(c))
        .catch(() => {});
    };
    refresh();
    window.addEventListener("focus", refresh);
    return () => {
      cancelled = true;
      window.removeEventListener("focus", refresh);
    };
  });

  // P10 设置中心：可配置的编辑器字体与 tab 宽度（diff 正文 / 冲突编辑器）。
  $effect(() => {
    const root = document.documentElement;
    const font = settings.editorFont.trim();
    if (font) {
      root.style.setProperty(
        "--font-editor",
        `'${font.replace(/'/g, "")}', var(--font-mono, ui-monospace)`,
      );
    } else {
      root.style.removeProperty("--font-editor");
    }
    root.style.setProperty("--editor-tab-size", String(settings.editorTabSize));
  });

  // Backend events (watcher refresh + single-instance open) and window
  // drag-drop (Tauri intercepts drops; paths arrive via these events).
  $effect(() => {
    if (!isMainWindow) return;
    const offEvents = repos.initEvents();
    let unlistenDrag: (() => void) | undefined;
    let cancelled = false;
    getCurrentWebview()
      .onDragDropEvent((event) => {
        const payload = event.payload;
        if (payload.type === "enter" || payload.type === "over") {
          dragOver = true;
        } else if (payload.type === "leave") {
          dragOver = false;
        } else if (payload.type === "drop") {
          dragOver = false;
          for (const path of payload.paths) void repos.openPath(path);
        }
      })
      .then((un) => {
        if (cancelled) un();
        else unlistenDrag = un;
      });
    return () => {
      cancelled = true;
      offEvents();
      unlistenDrag?.();
    };
  });
</script>

{@render children()}

{#if dragOver}
  <div
    class="pointer-events-none fixed inset-0 z-50 flex items-center justify-center bg-primary/10 backdrop-blur-xs"
  >
    <div
      class="rounded-xl border-2 border-dashed border-primary/60 bg-background/95 px-8 py-6 text-sm font-medium shadow-lg"
    >
      {t("app.dropToOpen")}
    </div>
  </div>
{/if}

<ToastHost />
{#if isMainWindow}
  <CommandPalette />
  <SettingsDialog />
  <RepoSettingsDialog
    bind:open={appDialogs.repoSettingsOpen}
    repoId={appDialogs.repoSettingsRepoId}
  />
  <OpLogDialog />
  <UpdateDialog />
{/if}
