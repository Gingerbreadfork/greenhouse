/** A wait this long between ticks means the window was hidden or asleep. */
const GAP_MS = 2500;

/**
 * Returns a function to call on every tick, before the page changes. It marks
 * the root while a tick carries more than one step of progress, so the bars
 * land at once instead of sweeping across the time away.
 */
export function catchUpMarker(root: HTMLElement = document.documentElement) {
  let last: number | null = null;
  let owed = false;

  return (now = performance.now()) => {
    const late = last !== null && now - last > GAP_MS;
    last = now;
    // A frame still owed from an earlier tick means the page is not being drawn.
    if (late || owed) root.dataset.catchup = '';
    if (owed) return;
    owed = true;
    // The first frame draws the change. The mark has to outlast it.
    requestAnimationFrame(() =>
      requestAnimationFrame(() => {
        owed = false;
        delete root.dataset.catchup;
      })
    );
  };
}
