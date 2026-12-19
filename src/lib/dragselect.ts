/** What a drag does to the selection it started with. */
export type DragMode = 'replace' | 'add' | 'toggle';

/** How far the pointer travels before a press becomes a drag. */
export const DRAG_SLOP = 4;

/** How close to an edge of the list the pointer starts it scrolling. */
export const EDGE = 28;
const SLOWEST = 140;
const FASTEST = 1800;

/** Shift adds to the selection, Ctrl flips it, and a plain drag replaces it. */
export function dragMode(event: { shiftKey: boolean; ctrlKey: boolean; metaKey: boolean }): DragMode {
  if (event.ctrlKey || event.metaKey) return 'toggle';
  return event.shiftKey ? 'add' : 'replace';
}

/**
 * The first and last row a drag between two heights reaches, or null when it
 * reaches none. Rows are `rowHeight` tall and start at `top`.
 */
export function rowsCovered(
  from: number,
  to: number,
  top: number,
  rowHeight: number,
  count: number
): [number, number] | null {
  if (count <= 0 || rowHeight <= 0) return null;
  const first = Math.max(0, Math.floor((Math.min(from, to) - top) / rowHeight));
  const last = Math.min(count - 1, Math.floor((Math.max(from, to) - top) / rowHeight));
  return first <= last ? [first, last] : null;
}

/** The selection a drag over `covered` leaves, given the one it started with. */
export function dragSelection(base: number[], covered: number[], mode: DragMode): number[] {
  if (mode === 'replace') return covered;
  const had = new Set(base);
  const fresh = covered.filter((id) => !had.has(id));
  if (mode === 'add') return [...base, ...fresh];
  const hit = new Set(covered);
  return [...base.filter((id) => !hit.has(id)), ...fresh];
}

/**
 * How fast the list scrolls, in pixels a second, for a pointer at `y` in a
 * box `height` tall. It scrolls near an edge and faster beyond it, upwards
 * when negative.
 */
export function edgeSpeed(y: number, height: number): number {
  const over = Math.max(EDGE - y, y - (height - EDGE));
  if (over <= 0) return 0;
  const speed = Math.min(FASTEST, SLOWEST + over * 14);
  return y < height / 2 ? -speed : speed;
}
