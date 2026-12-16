<script lang="ts">
  /**
   * Horizontal grip that resizes a panel stacked BELOW it (commit box).
   * Same pointer-capture model as PanelResizer, on the Y axis: dragging up
   * grows the panel, dragging down shrinks it. Keyboard: ArrowUp/ArrowDown.
   */
  let {
    height = $bindable(200),
    min = 120,
    max = 480,
    dragging = $bindable(false),
    /** Called with the final height when a drag ends or after a keyboard
     *  step — call sites persist it here (not on every pointermove). */
    onCommit = undefined,
  }: {
    height?: number;
    min?: number;
    max?: number;
    dragging?: boolean;
    onCommit?: (height: number) => void;
  } = $props();

  // clientY deltas (not movementY): reliable across engines/WebView versions.
  let lastY = 0;
  /** Whether the current drag actually changed the height. */
  let moved = false;

  function onPointerDown(event: PointerEvent): void {
    dragging = true;
    moved = false;
    lastY = event.clientY;
    (event.currentTarget as Element).setPointerCapture(event.pointerId);
  }

  function onPointerMove(event: PointerEvent): void {
    if (!dragging) return;
    const delta = event.clientY - lastY;
    lastY = event.clientY;
    if (delta === 0) return;
    moved = true;
    // Panel sits below the grip: moving the pointer up (negative delta) grows it.
    height = Math.min(max, Math.max(min, height - delta));
  }

  function onPointerUp(): void {
    if (!dragging) return;
    dragging = false;
    if (moved) onCommit?.(height);
  }

  function onKeyDown(event: KeyboardEvent): void {
    const step = event.key === "ArrowUp" ? 8 : event.key === "ArrowDown" ? -8 : 0;
    if (step === 0) return;
    event.preventDefault();
    height = Math.min(max, Math.max(min, height + step));
    onCommit?.(height);
  }
</script>

<!-- Must sit directly in a flex column (self-stretch keeps it full-width):
     wrapping it in a plain div collapses the grip to width 0. The ::before
     widens the hit area to ~12px while the visible line stays 4px. -->
<button
  type="button"
  aria-label="Resize commit panel"
  class="relative h-1 shrink-0 cursor-row-resize touch-none self-stretch bg-transparent transition-colors before:absolute before:inset-x-0 before:-top-1.5 before:-bottom-1.5 before:content-[''] hover:bg-primary/20 {dragging
    ? 'bg-primary/30'
    : ''}"
  onpointerdown={onPointerDown}
  onpointermove={onPointerMove}
  onpointerup={onPointerUp}
  onpointercancel={onPointerUp}
  onkeydown={onKeyDown}
></button>
