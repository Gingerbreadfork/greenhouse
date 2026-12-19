<script lang="ts">
  import { onDestroy, tick, untrack } from 'svelte';
  import Icon from './Icon.svelte';
  import TorrentRow from './TorrentRow.svelte';
  import PendingRow from './PendingRow.svelte';
  import { store, toggleAction, type SortKey } from '../store.svelte';
  import {
    DRAG_SLOP,
    EDGE,
    dragMode,
    dragSelection,
    edgeSpeed,
    rowsCovered,
    type DragMode
  } from '../dragselect';

  let {
    onaction,
    ontrackers,
    onbulktrackers,
    onbulk,
    oncontext,
    onpick
  }: {
    onaction: (id: number, action: 'pause' | 'start' | 'remove' | 'delete' | 'reveal') => void;
    ontrackers: (id: number) => void;
    onbulktrackers: () => void;
    onbulk: (action: 'pause' | 'start' | 'remove' | 'delete') => void;
    oncontext: (event: MouseEvent, id: number) => void;
    onpick: () => void;
  } = $props();

  const sorts: { key: SortKey; label: string }[] = [
    { key: 'added', label: 'Date added' },
    { key: 'name', label: 'Name' },
    { key: 'label', label: 'Label' },
    { key: 'progress', label: 'Progress' },
    { key: 'size', label: 'Size' },
    { key: 'down', label: 'Download speed' },
    { key: 'up', label: 'Upload speed' },
    { key: 'ratio', label: 'Ratio' }
  ];

  let sortOpen = $state(false);
  let sortButton = $state<HTMLButtonElement | null>(null);
  let grid = $state<HTMLElement | null>(null);

  const sortLabel = $derived(sorts.find((s) => s.key === store.sortKey)?.label ?? 'Date added');
  const count = $derived(store.selectedTorrents.length);
  const labelShown = $derived(
    store.labelFilter === null
      ? null
      : (store.labels.find((l) => l.id === store.labelFilter)?.name ?? 'No label')
  );
  const narrowed = $derived(
    store.labelFilter !== null || store.trackerFilter !== null || store.troubleFilter
  );
  /** Adds still waiting for metadata belong with the downloads, and have no label yet. */
  const pending = $derived(
    !narrowed && (store.filter === 'all' || store.filter === 'downloading') ? store.pending : []
  );

  const headings: Record<string, string> = {
    all: 'All downloads',
    downloading: 'Downloading',
    seeding: 'Seeding',
    paused: 'Paused',
    finished: 'Finished',
    issues: 'Needs attention'
  };

  function pickSort(key: SortKey) {
    if (store.sortKey === key) {
      store.sortDir = store.sortDir === 'asc' ? 'desc' : 'asc';
    } else {
      store.sortKey = key;
      store.sortDir = key === 'name' || key === 'added' ? 'asc' : 'desc';
    }
    sortOpen = false;
  }

  /** Keeps DOM focus on the row the keyboard cursor is on. */
  async function focusCursor() {
    await tick();
    const el = grid?.querySelector<HTMLElement>(`[data-row-id="${store.cursor}"]`);
    el?.focus({ preventScroll: true });
    el?.scrollIntoView({ block: 'nearest' });
  }

  function onRowClick(event: MouseEvent, id: number) {
    if (event.shiftKey) store.extendTo(id);
    else if (event.ctrlKey || event.metaKey) store.toggleSelect(id);
    else store.selectOnly(id);
  }

  /** Whether the pointer is on the list's scrollbar, which is left to scroll. */
  function onScrollbar(event: MouseEvent) {
    return grid !== null && event.clientX - grid.getBoundingClientRect().left >= grid.clientWidth;
  }

  /** A click on the space below the rows lets go of the selection. */
  function onGridClick(event: MouseEvent) {
    if (event.target !== grid || event.shiftKey || event.ctrlKey || event.metaKey) return;
    if (!onScrollbar(event)) store.clearSelection();
  }

  /** A press in the list, which becomes a drag once the pointer has travelled. */
  interface Press {
    /** Where the button went down and where the pointer is now, in the window. */
    downX: number;
    downY: number;
    clientX: number;
    clientY: number;
    /** Where the button went down, in the scrolled content. */
    x: number;
    y: number;
    mode: DragMode;
    /** The selection and the scroll the drag started with, which Escape puts back. */
    base: number[];
    scrolled: number;
    /** The rows reached, and whether the drag runs down the list. */
    reach: [number, number] | null;
    down: boolean;
    /** An edge scrolls once the pointer has been clear of it. */
    scrollsUp: boolean;
    scrollsDown: boolean;
  }

  let press: Press | null = null;
  let dragging = $state(false);
  /** The rectangle drawn over the list while dragging. */
  let band = $state.raw<{ left: number; top: number; width: number; height: number } | null>(null);
  /** Whether the bulk bar was up when the drag began. */
  let bulkAtPress = $state(false);
  // The bar waits for the drag to end, so the list keeps its height under the pointer.
  const bulkShown = $derived(dragging ? bulkAtPress : count > 1);

  let frame = 0;
  let lastFrame = 0;
  let carry = 0;

  const clamp = (value: number, max: number) => Math.min(max, Math.max(0, value));

  function onGridDown(event: MouseEvent) {
    if (event.button !== 0 || !grid || store.visible.length === 0) return;
    if (event.target instanceof Element && event.target.closest('button')) return;
    if (onScrollbar(event)) return;
    endPress();
    const box = grid.getBoundingClientRect();
    const y = event.clientY - box.top;
    press = {
      downX: event.clientX,
      downY: event.clientY,
      clientX: event.clientX,
      clientY: event.clientY,
      x: event.clientX - box.left,
      y: y + grid.scrollTop,
      mode: dragMode(event),
      base: [],
      scrolled: grid.scrollTop,
      reach: null,
      down: true,
      scrollsUp: y >= EDGE,
      scrollsDown: y <= grid.clientHeight - EDGE
    };
    window.addEventListener('mousemove', onDragMove);
    window.addEventListener('mouseup', onDragUp);
  }

  function onDragMove(event: MouseEvent) {
    if (!press) return;
    // The button came up somewhere that did not say so.
    if ((event.buttons & 1) === 0) return endPress();
    press.clientX = event.clientX;
    press.clientY = event.clientY;
    if (!dragging) {
      const travelled = Math.hypot(event.clientX - press.downX, event.clientY - press.downY);
      if (travelled < DRAG_SLOP) return;
      press.base = [...store.selection];
      bulkAtPress = count > 1;
      dragging = true;
      window.addEventListener('keydown', onDragKey, true);
    }
    sweep();
    if (!frame) frame = requestAnimationFrame(scrollAtEdge);
  }

  function onDragUp(event: MouseEvent) {
    if (event.button !== 0) return;
    if (dragging) swallowClick();
    endPress();
  }

  function onDragKey(event: KeyboardEvent) {
    if (event.key !== 'Escape') return;
    // Handled here, so the window does not also clear the selection.
    event.preventDefault();
    event.stopPropagation();
    endPress(false);
    window.addEventListener('mouseup', swallowClick, { once: true });
  }

  /** Stops the click that follows a drag from selecting whatever it ends on. */
  function swallowClick() {
    const swallow = (event: MouseEvent) => {
      event.preventDefault();
      event.stopPropagation();
    };
    window.addEventListener('click', swallow, { capture: true, once: true });
    setTimeout(() => window.removeEventListener('click', swallow, true));
  }

  /** Selects the rows the drag reaches and draws the band over them. */
  function sweep() {
    if (!press || !grid) return;
    const box = grid.getBoundingClientRect();
    const x = clamp(press.clientX - box.left, grid.clientWidth);
    const y = clamp(press.clientY - box.top, grid.clientHeight);
    const from = press.y - grid.scrollTop;
    band = {
      left: Math.min(press.x, x),
      top: Math.min(from, y),
      width: Math.abs(x - press.x),
      height: Math.abs(y - from)
    };

    const first = grid.querySelector('[data-row-id]');
    const last = grid.lastElementChild;
    if (!first || !last) return;
    const rows = store.visible;
    const top = first.getBoundingClientRect().top;
    const rowHeight = (last.getBoundingClientRect().bottom - top) / rows.length;
    const to = y + grid.scrollTop;
    press.down = to >= press.y;
    press.reach = rowsCovered(press.y, to, top - box.top + grid.scrollTop, rowHeight, rows.length);
    const covered = press.reach
      ? rows.slice(press.reach[0], press.reach[1] + 1).map((t) => t.id)
      : [];
    const next = dragSelection(press.base, covered, press.mode);
    const now = store.selection;
    if (next.length !== now.length || next.some((id, i) => id !== now[i])) store.selection = next;
  }

  /** Scrolls the list while the pointer is held at its top or bottom edge. */
  function scrollAtEdge(now: number) {
    frame = 0;
    if (!press || !dragging || !grid) return;
    const y = press.clientY - grid.getBoundingClientRect().top;
    const height = grid.clientHeight;
    if (y >= EDGE) press.scrollsUp = true;
    if (y <= height - EDGE) press.scrollsDown = true;
    let speed = edgeSpeed(y, height);
    if (speed < 0 && y >= 0 && !press.scrollsUp) speed = 0;
    if (speed > 0 && y <= height && !press.scrollsDown) speed = 0;
    if (speed === 0) {
      lastFrame = 0;
      carry = 0;
      return;
    }
    carry += (speed * (lastFrame ? Math.min(50, now - lastFrame) : 16)) / 1000;
    lastFrame = now;
    const step = Math.trunc(carry);
    carry -= step;
    const before = grid.scrollTop;
    grid.scrollTop = before + step;
    // Nothing moved, so the list is at its end.
    if (step !== 0 && grid.scrollTop === before) return;
    frame = requestAnimationFrame(scrollAtEdge);
  }

  /** Ends a press. A drag keeps what it selected, or puts back what was there. */
  function endPress(keep = true) {
    window.removeEventListener('mousemove', onDragMove);
    window.removeEventListener('mouseup', onDragUp);
    window.removeEventListener('keydown', onDragKey, true);
    cancelAnimationFrame(frame);
    frame = 0;
    lastFrame = 0;
    carry = 0;
    const done = press;
    press = null;
    if (!done || !dragging) return;
    dragging = false;
    band = null;
    if (!keep) {
      store.selection = done.base;
      if (grid) grid.scrollTop = done.scrolled;
      return;
    }
    const ends = done.reach?.map((index) => store.visible[index]?.id ?? null) ?? [null, null];
    const [from, to] = done.down ? ends : [ends[1], ends[0]];
    // One row dragged over on its own is selected as a click selects it.
    if (done.mode === 'replace' && to !== null && from === to) store.selectOnly(to);
    else store.settleDrag(from, to);
    if (to !== null) focusCursor();
  }

  // A list that changes under a drag is swept again where the pointer rests.
  $effect(() => {
    const torrents = store.torrents;
    void store.visible;
    if (!dragging) return;
    untrack(() => {
      if (!press) return;
      const here = new Set(torrents.map((t) => t.id));
      press.base = press.base.filter((id) => here.has(id));
      sweep();
    });
  });

  onDestroy(() => endPress(false));

  function onSortKey(event: KeyboardEvent) {
    if (event.key !== 'Escape' || !sortOpen) return;
    // Handled here, so the window does not also close the inspector.
    event.preventDefault();
    event.stopPropagation();
    sortOpen = false;
    sortButton?.focus();
  }

  function onGridKey(event: KeyboardEvent) {
    if (dragging) return;
    // Keys act only on a row that is in view.
    const cursorTorrent = store.cursorShown ? store.selected : null;
    // A focused button in a row answers Enter and Space itself.
    const onButton = event.target instanceof Element && event.target.closest('button') !== null;
    if (onButton && (event.key === 'Enter' || event.key === ' ')) return;

    switch (event.key) {
      case 'ArrowDown':
        event.preventDefault();
        store.moveCursor(1, event.shiftKey);
        focusCursor();
        return;
      case 'ArrowUp':
        event.preventDefault();
        store.moveCursor(-1, event.shiftKey);
        focusCursor();
        return;
      case 'PageDown':
        event.preventDefault();
        store.moveCursor(8, event.shiftKey);
        focusCursor();
        return;
      case 'PageUp':
        event.preventDefault();
        store.moveCursor(-8, event.shiftKey);
        focusCursor();
        return;
      case 'Home':
        event.preventDefault();
        store.cursorTo(0, event.shiftKey);
        focusCursor();
        return;
      case 'End':
        event.preventDefault();
        store.cursorTo(-1, event.shiftKey);
        focusCursor();
        return;
      case 'a':
      case 'A':
        if (event.ctrlKey || event.metaKey) {
          event.preventDefault();
          store.selectAllVisible();
        }
        return;
      case 'Enter':
        if (cursorTorrent) {
          event.preventDefault();
          store.inspectorOpen = !store.inspectorOpen;
        }
        return;
      case ' ':
        if (cursorTorrent) {
          event.preventDefault();
          if (count > 1) onbulk(toggleAction(store.selectedTorrents));
          else onaction(cursorTorrent.id, toggleAction([cursorTorrent]));
        }
        return;
      case 'Delete':
      case 'Backspace':
        if (cursorTorrent) {
          event.preventDefault();
          const action = event.shiftKey ? 'delete' : 'remove';
          if (count > 1) onbulk(action);
          else onaction(cursorTorrent.id, action);
        }
        return;
    }
  }
</script>

<svelte:window onclick={() => (sortOpen = false)} />

<section class="list">
  <header>
    <h1>{headings[store.filter]}</h1>
    <span class="tally num">{store.visible.length}</span>
    {#if labelShown !== null}
      <button
        class="narrow"
        title="Stop filtering by this label"
        aria-label="Stop filtering by the label {labelShown}"
        onclick={() => (store.labelFilter = null)}
      >
        <Icon name="tag" size={12} />
        <span>{labelShown}</span>
        <Icon name="close" size={11} stroke={2} />
      </button>
    {/if}
    {#if store.trackerFilter !== null}
      <button
        class="narrow"
        title="Stop filtering by this tracker"
        aria-label="Stop filtering by the tracker {store.trackerFilter}"
        onclick={() => (store.trackerFilter = null)}
      >
        <Icon name="link" size={12} />
        <span>{store.trackerFilter}</span>
        <Icon name="close" size={11} stroke={2} />
      </button>
    {/if}
    {#if store.troubleFilter}
      <button
        class="narrow"
        title="Stop showing only torrents with tracker problems"
        aria-label="Stop showing only torrents with tracker problems"
        onclick={() => (store.troubleFilter = false)}
      >
        <Icon name="alert" size={12} />
        <span>Tracker problems</span>
        <Icon name="close" size={11} stroke={2} />
      </button>
    {/if}
    <div class="grow"></div>
    <div class="sorter" role="presentation" onkeydown={onSortKey}>
      <button
        bind:this={sortButton}
        class="sort"
        aria-haspopup="menu"
        aria-expanded={sortOpen}
        onclick={(e) => {
          e.stopPropagation();
          sortOpen = !sortOpen;
        }}
      >
        <Icon name="arrowUpDown" size={14} />
        <span>{sortLabel}</span>
        <span class="dir" class:up={store.sortDir === 'asc'}>
          <Icon name="chevronDown" size={12} stroke={2} />
        </span>
      </button>
      {#if sortOpen}
        <ul class="menu" role="menu">
          {#each sorts as s (s.key)}
            <li>
              <button
                role="menuitem"
                class:on={store.sortKey === s.key}
                onclick={(e) => {
                  e.stopPropagation();
                  pickSort(s.key);
                }}
              >
                <span>{s.label}</span>
                {#if store.sortKey === s.key}<Icon name="check" size={13} />{/if}
              </button>
            </li>
          {/each}
        </ul>
      {/if}
    </div>
  </header>

  <div class="pane">
    <div
      class={['scroll', { dragging }]}
      role="grid"
      tabindex={-1}
      aria-label="Torrents"
      aria-multiselectable="true"
      aria-rowcount={store.visible.length}
      bind:this={grid}
      onkeydown={onGridKey}
      onmousedown={onGridDown}
      onclick={onGridClick}
      onscroll={() => dragging && sweep()}
    >
      {#if !store.ready}
        <div class="waiting" aria-live="polite">
          {#each [58, 41, 66, 35, 49] as width, i (i)}
            <div class="skeleton" style:--i={i}>
              <span class="sk-mark"></span>
              <span class="sk-lines">
                <span class="sk-line wide" style:width="{width}%"></span>
                <span class="sk-line" style:width="{Math.round(width * 0.55)}%"></span>
              </span>
            </div>
          {/each}
        </div>
      {:else if store.visible.length === 0 && pending.length === 0}
        <div class="empty">
          {#if store.torrents.length === 0}
            <span class="glyph"><Icon name="seedling" size={30} stroke={1.5} /></span>
            <h2>Nothing growing yet</h2>
            <p>
              Paste a magnet link into the search bar at the top, or drop a .torrent file anywhere
              in this window.
            </p>
            <button class="primary" onclick={onpick}>
              <Icon name="plus" size={15} stroke={2} />
              Choose a torrent file
            </button>
          {:else}
            <h2>No torrents here</h2>
            <p>Nothing matches this view right now.</p>
            <button class="ghost" onclick={() => store.clearFilters()}>
              Show all downloads
            </button>
          {/if}
        </div>
      {:else}
        {#each pending as add (add.token)}
          <PendingRow pending={add} oncancel={() => store.cancelPending(add.token)} />
        {/each}
        {#each store.visible as torrent, index (torrent.id)}
          <TorrentRow
            {torrent}
            label={store.labelOf(torrent)?.name}
            selected={store.isSelected(torrent.id)}
            isCursor={store.cursorShown ? store.cursor === torrent.id : index === 0}
            bulkMode={count > 1 || dragging}
            onselect={(e) => onRowClick(e, torrent.id)}
            oncontext={(e) => oncontext(e, torrent.id)}
            onaction={(action) => onaction(torrent.id, action)}
            ontrackers={() => ontrackers(torrent.id)}
          />
        {/each}
      {/if}
    </div>
    {#if band}
      <div
        class="band"
        aria-hidden="true"
        style:left="{band.left}px"
        style:top="{band.top}px"
        style:width="{band.width}px"
        style:height="{band.height}px"
      ></div>
    {/if}
  </div>

  {#if bulkShown}
    <div class="bulk" role="toolbar" aria-label="Actions for the selected torrents">
      <span class="bulk-count num">{count} selected</span>
      <div class="bulk-actions">
        <button title="Resume" onclick={() => onbulk('start')}>
          <Icon name="play" size={13} /> <span class="label">Resume</span>
        </button>
        <button title="Pause" onclick={() => onbulk('pause')}>
          <Icon name="pause" size={13} /> <span class="label">Pause</span>
        </button>
        <button class="feature" title="Add trackers" onclick={onbulktrackers}>
          <Icon name="link" size={13} /> <span class="label">Add trackers</span>
        </button>
        <button class="danger" title="Remove" onclick={() => onbulk('remove')}>
          <Icon name="trash" size={13} /> <span class="label">Remove</span>
        </button>
      </div>
      <button class="clear" onclick={() => store.clearSelection()}>Clear</button>
    </div>
  {/if}
</section>

<style>
  .list {
    container: list / inline-size;
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    background: var(--ground);
  }

  header {
    display: flex;
    align-items: center;
    gap: 9px;
    height: 44px;
    flex: none;
    padding: 0 14px;
    border-bottom: 1px solid var(--line);
  }

  h1 {
    margin: 0;
    font-size: 13.5px;
    font-weight: 600;
    letter-spacing: 0.005em;
  }

  .tally {
    font-size: 11.5px;
    color: var(--ink-faint);
    padding: 1px 6px;
    border-radius: 99px;
    background: var(--surface);
  }

  .narrow {
    flex: 0 1 auto;
    min-width: 0;
    display: flex;
    align-items: center;
    gap: 5px;
    height: 22px;
    padding: 0 7px;
    border: 1px solid var(--line);
    border-radius: 99px;
    background: transparent;
    color: var(--ink-dim);
    font-size: 11.5px;
  }

  .narrow span {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .narrow:hover { color: var(--ink); border-color: var(--ink-faint); }

  .grow { flex: 1; }

  .sorter { position: relative; flex: none; }

  .sort {
    display: flex;
    align-items: center;
    gap: 7px;
    height: 27px;
    padding: 0 10px;
    border: 1px solid var(--line-soft);
    border-radius: var(--r-md);
    background: transparent;
    color: var(--ink-dim);
    font-size: 12px;
    transition: border-color var(--fast) var(--ease), color var(--fast) var(--ease);
  }

  .sort:hover { color: var(--ink); border-color: var(--line); }

  .dir {
    display: grid;
    place-items: center;
    color: var(--ink-faint);
    transition: transform var(--fast) var(--ease);
  }

  .dir.up { transform: rotate(180deg); }

  .menu {
    position: absolute;
    top: calc(100% + 6px);
    right: 0;
    z-index: 40;
    min-width: 196px;
    margin: 0;
    padding: 5px;
    list-style: none;
    border-radius: var(--r-md);
    background: var(--raised);
    box-shadow: var(--shadow-pop);
  }

  .menu button {
    width: 100%;
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
    height: 28px;
    padding: 0 8px;
    border: 0;
    border-radius: var(--r-sm);
    background: transparent;
    color: var(--ink-dim);
    font-size: 12.5px;
    text-align: left;
  }

  .menu button:hover { background: var(--surface-hi); color: var(--ink); }
  .menu button.on { color: var(--accent); }

  .pane {
    position: relative;
    flex: 1;
    min-height: 0;
    display: flex;
    overflow: hidden;
  }

  .scroll {
    flex: 1;
    min-width: 0;
    overflow-y: auto;
    overscroll-behavior: contain;
    outline: none;
  }

  /* Rows under a drag take no hover of their own. */
  .scroll.dragging > :global(*) { pointer-events: none; }

  .band {
    position: absolute;
    z-index: 5;
    border: 1px solid color-mix(in srgb, var(--accent) 70%, transparent);
    border-radius: 2px;
    background: color-mix(in srgb, var(--accent) 12%, transparent);
    pointer-events: none;
  }

  /* Shown until the first snapshot arrives. */
  .waiting { padding-top: 0; }

  .skeleton {
    display: flex;
    align-items: center;
    gap: 12px;
    height: var(--row-h);
    padding: 0 14px 0 12px;
    border-bottom: 1px solid var(--line-soft);
    opacity: 0;
    animation: settle 420ms var(--ease) forwards;
    animation-delay: calc(var(--i) * 45ms);
  }

  .sk-mark {
    width: 26px;
    height: 26px;
    flex: none;
    border-radius: var(--r-sm);
    background: var(--surface-hi);
  }

  .sk-lines { display: flex; flex-direction: column; gap: 6px; flex: 1; }

  .sk-line {
    height: 8px;
    border-radius: 99px;
    background: var(--surface-hi);
  }

  .sk-line.wide { height: 9px; }

  .empty {
    height: 100%;
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    gap: 6px;
    padding: 0 32px 40px;
    text-align: center;
  }

  .glyph {
    display: grid;
    place-items: center;
    width: 56px;
    height: 56px;
    margin-bottom: 10px;
    border-radius: 50%;
    color: var(--flow);
    background: var(--flow-wash);
  }

  .empty h2 {
    margin: 0;
    font-size: 15px;
    font-weight: 600;
  }

  .empty p {
    margin: 0;
    max-width: 42ch;
    font-size: 12.5px;
    line-height: 1.55;
    color: var(--ink-faint);
  }

  .primary {
    display: inline-flex;
    align-items: center;
    gap: 7px;
    height: 32px;
    margin-top: 16px;
    padding: 0 15px 0 12px;
    border: 0;
    border-radius: var(--r-md);
    background: var(--accent);
    color: var(--accent-ink);
    font-size: 12.5px;
    font-weight: 550;
  }

  .primary:hover { filter: brightness(1.08); }

  .ghost {
    margin-top: 10px;
    height: 28px;
    padding: 0 12px;
    border: 1px solid var(--line);
    border-radius: var(--r-md);
    background: transparent;
    color: var(--ink-dim);
    font-size: 12.5px;
  }

  .ghost:hover { color: var(--ink); border-color: var(--ink-faint); }

  .bulk {
    flex: none;
    display: flex;
    align-items: center;
    gap: 14px;
    padding: 9px 14px;
    border-top: 1px solid var(--line);
    background: var(--surface);
    animation: rise 160ms var(--ease);
  }

  .bulk-count {
    font-size: 12px;
    font-weight: 600;
    color: var(--ink);
  }

  .bulk-actions {
    flex: 1;
    display: flex;
    gap: 6px;
  }

  .bulk-actions button {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    height: 28px;
    padding: 0 11px;
    border: 1px solid var(--line);
    border-radius: var(--r-md);
    background: var(--raised);
    color: var(--ink-dim);
    font-size: 12px;
  }

  .bulk-actions button:hover { color: var(--ink); border-color: var(--ink-faint); }

  .bulk-actions .feature {
    border-color: transparent;
    background: var(--accent);
    color: var(--accent-ink);
    font-weight: 550;
  }

  .bulk-actions .feature:hover { filter: brightness(1.08); border-color: transparent; }

  .bulk-actions .danger:hover {
    background: var(--alarm);
    border-color: var(--alarm);
    color: #fff;
  }

  .clear {
    border: 0;
    background: none;
    color: var(--ink-faint);
    font-size: 12px;
  }

  .clear:hover { color: var(--ink); text-decoration: underline; }

  /* Icons only when the list is too narrow for the labels. */
  @container list (max-width: 592px) {
    .bulk-actions button {
      position: relative;
      width: 28px;
      padding: 0;
      justify-content: center;
    }

    .bulk-actions .label {
      position: absolute;
      width: 1px;
      height: 1px;
      overflow: hidden;
      clip-path: inset(50%);
      white-space: nowrap;
    }
  }

  @keyframes settle {
    to { opacity: 1; }
  }

  @keyframes rise {
    from { transform: translateY(100%); }
  }
</style>
