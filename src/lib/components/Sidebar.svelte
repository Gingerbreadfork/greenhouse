<script lang="ts">
  import Icon from './Icon.svelte';
  import Throughput from './Throughput.svelte';
  import { store, type Filter } from '../store.svelte';
  import { NO_LABEL } from '../labels';

  let { onshortcuts }: { onshortcuts: () => void } = $props();

  const filters: { key: Filter; label: string; icon: string }[] = [
    { key: 'all', label: 'All downloads', icon: 'inbox' },
    { key: 'downloading', label: 'Downloading', icon: 'download' },
    { key: 'seeding', label: 'Seeding', icon: 'upload' },
    { key: 'paused', label: 'Paused', icon: 'pause' },
    { key: 'finished', label: 'Finished', icon: 'check' },
    { key: 'issues', label: 'Needs attention', icon: 'alert' }
  ];

  /** Tracker hosts listed before the rest are asked for. */
  const HOSTS_SHOWN = 5;

  type Group = 'labels' | 'trackers';
  const folded = $derived(store.settings?.sidebar_folded ?? []);
  let allHosts = $state(false);

  let scroller = $state<HTMLElement | null>(null);
  /** There are filters below the ones in view. */
  let moreBelow = $state(false);

  function measure() {
    const el = scroller;
    if (el) moreBelow = el.scrollHeight - el.clientHeight - el.scrollTop > 2;
  }

  // Follows the window and the lists inside as either changes height.
  $effect(() => {
    const el = scroller;
    if (!el || typeof ResizeObserver === 'undefined') return;
    const resized = new ResizeObserver(measure);
    resized.observe(el);
    if (el.firstElementChild) resized.observe(el.firstElementChild);
    return () => resized.disconnect();
  });

  const hosts = $derived.by(() => {
    const all = store.trackerHosts;
    if (allHosts || all.length <= HOSTS_SHOWN) return all;
    // The host being filtered by is listed even when it is not among the first.
    const first = all.slice(0, HOSTS_SHOWN);
    const picked = all.find((h) => h.host === store.trackerFilter);
    return picked && !first.includes(picked) ? [...first, picked] : first;
  });

  function go(filter: Filter) {
    store.filter = filter;
    store.view = 'torrents';
  }

  /** Filters by a label, or stops when it is the one already filtered by. */
  function byLabel(id: string) {
    store.labelFilter = store.view === 'torrents' && store.labelFilter === id ? null : id;
    store.view = 'torrents';
  }

  function byTracker(host: string) {
    store.trackerFilter = store.view === 'torrents' && store.trackerFilter === host ? null : host;
    store.view = 'torrents';
  }

  /** Shows only the torrents with a tracker problem, or stops doing so. */
  function byTrouble() {
    store.troubleFilter = !(store.view === 'torrents' && store.troubleFilter);
    store.view = 'torrents';
  }

  function fold(group: Group) {
    const next = folded.includes(group) ? folded.filter((g) => g !== group) : [...folded, group];
    store.patchSettings({ sidebar_folded: next });
  }
</script>

{#snippet heading(group: Group, title: string, filtering: boolean, trouble = 0)}
  <button class="fold" aria-expanded={!folded.includes(group)} onclick={() => fold(group)}>
    <span class={['chev', { open: !folded.includes(group) }]}>
      <Icon name="chevronRight" size={11} stroke={2.2} />
    </span>
    <span class="label">{title}</span>
    {#if trouble > 0 && folded.includes(group)}
      <span class="warn" title="Torrents with tracker problems">
        <Icon name="alert" size={11} />
        <span class="num">{trouble}</span>
      </span>
    {/if}
    {#if filtering && folded.includes(group)}
      <span class="dot" title="Filtering the list"></span>
    {/if}
  </button>
{/snippet}

<nav class="side">
  <div class="scroll" bind:this={scroller} onscroll={measure}>
    <div class="inner">
      <ul class="filters">
        {#each filters as f (f.key)}
          {@const count = store.counts[f.key]}
          <li>
            <button
              class="item"
              class:on={store.view === 'torrents' && store.filter === f.key}
              class:muted={count === 0}
              onclick={() => go(f.key)}
            >
              <Icon name={f.icon} size={15} />
              <span class="label">{f.label}</span>
              {#if count > 0}<span class="count num">{count}</span>{/if}
            </button>
          </li>
        {/each}
      </ul>

      <section class="group" aria-label="Labels">
        <div class="group-head">
          {@render heading('labels', 'Labels', store.labelFilter !== null)}
          <button
            class={['manage', { on: store.view === 'labels' }]}
            title="Manage labels"
            aria-label="Manage labels"
            onclick={() => (store.view = 'labels')}
          >
            <Icon name="sliders" size={13} />
          </button>
        </div>
        {#if !folded.includes('labels')}
          <ul class="filters sub">
            {#each store.labels as label (label.id)}
              {@const count = store.labelCounts.get(label.id) ?? 0}
              {@const on = store.view === 'torrents' && store.labelFilter === label.id}
              <li>
                <button
                  class={['item', { on, muted: count === 0 }]}
                  aria-pressed={on}
                  title={label.name}
                  onclick={() => byLabel(label.id)}
                >
                  <Icon name="tag" size={14} />
                  <span class="label">{label.name}</span>
                  {#if count > 0}<span class="count num">{count}</span>{/if}
                </button>
              </li>
            {/each}
            {#if store.labels.length > 0}
              {@const count = store.labelCounts.get(NO_LABEL) ?? 0}
              {@const on = store.view === 'torrents' && store.labelFilter === NO_LABEL}
              <li>
                <button
                  class={['item', { on, muted: count === 0 }]}
                  aria-pressed={on}
                  onclick={() => byLabel(NO_LABEL)}
                >
                  <span class="blank"></span>
                  <span class="label">No label</span>
                  {#if count > 0}<span class="count num">{count}</span>{/if}
                </button>
              </li>
            {:else}
              <li>
                <button class="item muted" onclick={() => (store.view = 'labels')}>
                  <Icon name="plus" size={14} />
                  <span class="label">Make a label</span>
                </button>
              </li>
            {/if}
          </ul>
        {/if}
      </section>

      {#if store.trackerHosts.length > 0}
        <section class="group" aria-label="Trackers">
          <div class="group-head">
            {@render heading(
              'trackers',
              'Trackers',
              store.trackerFilter !== null || store.troubleFilter,
              store.troubleCount
            )}
          </div>
          {#if !folded.includes('trackers')}
            <ul class="filters sub">
              {#if store.troubleCount > 0 || store.troubleFilter}
                {@const on = store.view === 'torrents' && store.troubleFilter}
                <li>
                  <button
                    class={['item', 'trouble', { on, muted: store.troubleCount === 0 }]}
                    aria-pressed={on}
                    title="Torrents a tracker has turned down, or whose trackers do not answer"
                    onclick={byTrouble}
                  >
                    <Icon name="alert" size={14} />
                    <span class="label">Tracker problems</span>
                    {#if store.troubleCount > 0}
                      <span class="count num">{store.troubleCount}</span>
                    {/if}
                  </button>
                </li>
              {/if}
              {#each hosts as h (h.host)}
                {@const on = store.view === 'torrents' && store.trackerFilter === h.host}
                <li>
                  <button
                    class={['item', { on, muted: h.count === 0 }]}
                    aria-pressed={on}
                    title={h.host}
                    onclick={() => byTracker(h.host)}
                  >
                    <span class="label host">{h.host}</span>
                    {#if h.count > 0}<span class="count num">{h.count}</span>{/if}
                  </button>
                </li>
              {/each}
              {#if store.trackerHosts.length > HOSTS_SHOWN}
                <li>
                  <button class="more" onclick={() => (allHosts = !allHosts)}>
                    {allHosts ? 'Show fewer' : `Show all ${store.trackerHosts.length}`}
                  </button>
                </li>
              {/if}
            </ul>
          {/if}
        </section>
      {/if}
    </div>
    <!-- Tab reaches every filter, so this is for the pointer alone. -->
    <div class="below" aria-hidden="true">
      {#if moreBelow}
        <button tabindex={-1} onclick={() => scroller?.scrollBy({ top: 150, behavior: 'smooth' })}>
          <Icon name="chevronDown" size={12} stroke={2.2} />
        </button>
      {/if}
    </div>
  </div>

  <div class="divide"></div>

  <ul class="filters views">
    <li>
      <button
        class="item"
        class:on={store.view === 'trackers'}
        onclick={() => (store.view = 'trackers')}
      >
        <Icon name="layers" size={15} />
        <span class="label">Tracker packs</span>
        {#if store.settings?.auto_apply_trackers}
          <span class="dot" title="Applied to new torrents"></span>
        {/if}
      </button>
    </li>
    <li>
      <button
        class="item"
        class:on={store.view === 'feeds'}
        onclick={() => (store.view = 'feeds')}
      >
        <Icon name="rss" size={15} />
        <span class="label">Feeds</span>
        {#if store.settings?.feeds.some((f) => f.enabled)}
          <span class="dot" title="Adding new items automatically"></span>
        {/if}
      </button>
    </li>
    <li>
      <button
        class="item"
        class:on={store.view === 'activity'}
        onclick={() => store.openActivity()}
      >
        <Icon name="history" size={15} />
        <span class="label">Activity</span>
        {#if store.unseenActivity > 0}
          <span class="dot" title="Something happened since you last looked"></span>
        {/if}
      </button>
    </li>
    <li>
      <button
        class="item"
        class:on={store.view === 'stats'}
        onclick={() => (store.view = 'stats')}
      >
        <Icon name="arrowUpDown" size={15} />
        <span class="label">Statistics</span>
      </button>
    </li>
    <li>
      <button
        class="item"
        class:on={store.view === 'settings'}
        onclick={() => (store.view = 'settings')}
      >
        <Icon name="sliders" size={15} />
        <span class="label">Settings</span>
      </button>
    </li>
    <li>
      <button
        class="item"
        class:on={store.view === 'about'}
        onclick={() => (store.view = 'about')}
      >
        <Icon name="seedling" size={15} />
        <span class="label">About</span>
      </button>
    </li>
  </ul>

  <div class="spacer"></div>

  <Throughput />

  <footer>
    <span>{store.session.peers_live} peers</span>
    <span class="sep">·</span>
    <span>{store.proxy.only ? 'DHT off' : `${store.session.dht_nodes ?? 0} DHT nodes`}</span>
    <span class="grow"></span>
    <button class="keys" onclick={onshortcuts} title="Keyboard shortcuts">
      <kbd>?</kbd>
    </button>
  </footer>
</nav>

<style>
  .side {
    width: var(--sidebar-w);
    flex: none;
    display: flex;
    flex-direction: column;
    background: var(--ground-sunk);
    border-right: 1px solid var(--line-soft);
  }

  /* The filters give way when the window is short. The views below stay put. */
  .scroll {
    flex: 0 1 auto;
    min-height: 96px;
    overflow-y: auto;
    overscroll-behavior: contain;
    scrollbar-width: none;
  }

  .scroll::-webkit-scrollbar { display: none; }

  /* Stays at the foot of the filters, over the rows that run on below. */
  .below {
    position: sticky;
    bottom: 0;
    height: 0;
  }

  .below button {
    position: absolute;
    left: 0;
    right: 0;
    bottom: 0;
    display: grid;
    place-items: end center;
    height: 34px;
    padding: 0 0 3px;
    border: 0;
    background: linear-gradient(to bottom, transparent, var(--ground-sunk) 70%);
    color: var(--ink-faint);
  }

  .below button:hover { color: var(--ink); }

  .filters {
    list-style: none;
    margin: 0;
    padding: 10px 8px 4px;
    display: flex;
    flex-direction: column;
    gap: 1px;
  }

  .filters.views { flex: none; }
  .filters.sub { padding-top: 1px; }

  .group-head {
    display: flex;
    align-items: center;
    gap: 2px;
    padding: 6px 8px 0;
  }

  .fold {
    flex: 1;
    min-width: 0;
    display: flex;
    align-items: center;
    gap: 5px;
    height: 24px;
    padding: 0 6px 0 5px;
    border: 0;
    border-radius: var(--r-sm);
    background: transparent;
    color: var(--ink-faint);
    font-size: 11px;
    font-weight: 600;
    text-align: left;
  }

  .fold:hover { color: var(--ink-dim); }

  .chev {
    display: grid;
    place-items: center;
    transition: transform var(--fast) var(--ease);
  }

  .chev.open { transform: rotate(90deg); }

  .manage {
    flex: none;
    display: grid;
    place-items: center;
    width: 24px;
    height: 24px;
    border: 0;
    border-radius: var(--r-sm);
    background: transparent;
    color: var(--ink-faint);
  }

  .manage:hover { background: var(--surface); color: var(--ink); }
  .manage.on { background: var(--surface-hi); color: var(--accent); }

  .sub .item { height: 26px; font-size: 12px; }

  .item.trouble :global(svg),
  .item.trouble.on :global(svg) { color: var(--alarm); }

  .warn {
    flex: none;
    display: flex;
    align-items: center;
    gap: 3px;
    font-size: 10.5px;
    font-weight: 500;
    color: var(--alarm);
  }
  .blank { width: 14px; flex: none; }
  .host { padding-left: 2px; }

  .more {
    height: 24px;
    padding: 0 11px;
    border: 0;
    background: transparent;
    color: var(--ink-faint);
    font-size: 11.5px;
  }

  .more:hover { color: var(--ink); }

  .item {
    width: 100%;
    display: flex;
    align-items: center;
    gap: 10px;
    height: 30px;
    padding: 0 9px;
    border: 0;
    border-radius: var(--r-md);
    background: transparent;
    color: var(--ink-dim);
    font-size: 12.5px;
    text-align: left;
    transition: background var(--fast) var(--ease), color var(--fast) var(--ease);
  }

  .item:hover { background: var(--surface); color: var(--ink); }

  .item.on {
    background: var(--surface-hi);
    color: var(--ink);
    font-weight: 550;
  }

  .item.on :global(svg) { color: var(--accent); }

  .item.muted { color: var(--ink-faint); }
  .item.muted:hover { color: var(--ink-dim); }

  .label {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .count {
    flex: none;
    font-size: 11px;
    color: var(--ink-faint);
    font-weight: 500;
  }

  .item.on .count { color: var(--ink-dim); }

  .dot {
    width: 5px;
    height: 5px;
    border-radius: 50%;
    background: var(--flow);
    flex: none;
  }

  .divide {
    flex: none;
    height: 1px;
    margin: 8px 16px;
    background: var(--line-soft);
  }

  .spacer { flex: 1; }

  footer {
    display: flex;
    align-items: center;
    gap: 5px;
    padding: 0 14px 12px;
    font-size: 10.5px;
    color: var(--ink-faint);
    white-space: nowrap;
  }

  footer > span { flex: none; }

  .sep { opacity: 0.5; }

  footer .grow { flex: 1; }

  .keys {
    border: 0;
    padding: 0;
    background: none;
    color: inherit;
  }

  .keys kbd {
    display: block;
    min-width: 17px;
    padding: 0 4px;
    border: 1px solid var(--line);
    border-bottom-width: 2px;
    border-radius: 4px;
    font-family: var(--font);
    font-size: 10px;
    line-height: 15px;
    color: var(--ink-faint);
  }

  .keys:hover kbd { color: var(--ink); border-color: var(--ink-faint); }
</style>
