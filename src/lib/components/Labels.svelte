<script lang="ts">
  import { tick } from 'svelte';
  import { open } from '@tauri-apps/plugin-dialog';
  import Icon from './Icon.svelte';
  import { api } from '../api';
  import { store } from '../store.svelte';
  import { checkLabelName, freeLabelName, limitNotes, parseHosts } from '../labels';
  import type { Label } from '../types';

  /** Hosts from the list offered for a label, at most. */
  const SUGGESTED = 6;

  /** Follow the general limit, never stop, or stop at the label's own figure. */
  type Rule = 'usual' | 'never' | 'own';

  interface Draft {
    id: string;
    download_dir: string;
    ratioRule: Rule;
    ratio: number | null;
    timeRule: Rule;
    hours: number | null;
    hosts: string;
  }

  const rules: { key: Rule; ratio: string; time: string }[] = [
    { key: 'usual', ratio: 'As usual', time: 'As usual' },
    { key: 'never', ratio: 'Never', time: 'Never' },
    { key: 'own', ratio: 'At', time: 'After' }
  ];

  const settings = $derived(store.settings!);
  const labels = $derived(settings.labels);

  let draft = $state<Draft | null>(null);
  let list = $state<HTMLElement | null>(null);

  const usualRatio = $derived(
    settings.seed_ratio_limit > 0 ? `ratio ${settings.seed_ratio_limit}` : 'no limit'
  );
  const usualTime = $derived(
    settings.seed_time_limit_minutes > 0
      ? `${+(settings.seed_time_limit_minutes / 60).toFixed(2)} hours`
      : 'no limit'
  );

  const positive = (value: number | null) =>
    typeof value === 'number' && Number.isFinite(value) && value > 0 ? value : null;

  /** Why the label being edited cannot be saved as it stands. */
  const problem = $derived.by(() => {
    if (!draft) return null;
    if (draft.ratioRule === 'own' && positive(draft.ratio) === null) {
      return 'Say which ratio to stop seeding at.';
    }
    if (draft.timeRule === 'own' && positive(draft.hours) === null) {
      return 'Say how many hours to seed for.';
    }
    return null;
  });

  const draftHosts = $derived(draft ? parseHosts(draft.hosts) : []);
  /** Hosts torrents in the list came with that the label being edited does not name yet. */
  const suggested = $derived(
    store.trackerHosts
      .filter((h) => !h.fromPack && !draftHosts.includes(h.host))
      .map((h) => h.host)
      .slice(0, SUGGESTED)
  );

  function write(next: Label[]) {
    return store.patchSettings({ labels: next }, 'that label');
  }

  function update(id: string, patch: Partial<Label>) {
    return write(labels.map((l) => (l.id === id ? { ...l, ...patch } : l)));
  }

  async function addLabel() {
    const label: Label = {
      id: `label-${Date.now().toString(36)}`,
      name: freeLabelName(labels),
      download_dir: '',
      seed_ratio_limit: null,
      seed_time_limit_minutes: null,
      tracker_hosts: []
    };
    if (!(await write([...labels, label]))) return;
    openEditor(label);
    await tick();
    list?.querySelector<HTMLInputElement>(`[data-label="${label.id}"] .label-name`)?.select();
  }

  function rename(label: Label, field: HTMLInputElement) {
    const checked = checkLabelName(labels, label.id, field.value);
    if ('problem' in checked) {
      store.toast('Could not rename that label', 'bad', checked.problem);
      field.value = label.name;
      return;
    }
    field.value = checked.name;
    if (checked.name !== label.name) update(label.id, { name: checked.name });
  }

  function openEditor(label: Label) {
    const ratio = label.seed_ratio_limit;
    const minutes = label.seed_time_limit_minutes;
    draft = {
      id: label.id,
      download_dir: label.download_dir,
      ratioRule: ratio === null ? 'usual' : ratio > 0 ? 'own' : 'never',
      ratio: ratio || null,
      timeRule: minutes === null ? 'usual' : minutes > 0 ? 'own' : 'never',
      hours: minutes ? +(minutes / 60).toFixed(2) : null,
      hosts: label.tracker_hosts.join(', ')
    };
  }

  async function saveEditor() {
    if (!draft || problem) return;
    const limit = (rule: Rule, own: number) => (rule === 'usual' ? null : rule === 'never' ? 0 : own);
    const saved = await update(draft.id, {
      download_dir: draft.download_dir.trim(),
      seed_ratio_limit: limit(draft.ratioRule, Math.round((positive(draft.ratio) ?? 0) * 100) / 100),
      seed_time_limit_minutes: limit(
        draft.timeRule,
        Math.max(1, Math.round((positive(draft.hours) ?? 0) * 60))
      ),
      tracker_hosts: draftHosts
    });
    if (saved) draft = null;
  }

  async function chooseFolder() {
    if (!draft) return;
    const picked = await open({
      directory: true,
      multiple: false,
      defaultPath: draft.download_dir || settings.download_dir || store.homeDir,
      title: 'Choose where torrents with this label are saved'
    });
    if (typeof picked === 'string' && draft) draft.download_dir = picked;
  }

  function addHost(host: string) {
    if (draft) draft.hosts = [...draftHosts, host].join(', ');
  }

  const plural = (n: number) => (n === 1 ? '1 torrent' : `${n} torrents`);

  async function remove(label: Label) {
    const at = labels.indexOf(label);
    const carried = store.torrents.filter((t) => t.label === label.id).map((t) => t.info_hash);
    const fed = settings.feeds.filter((f) => f.label === label.id).map((f) => f.id);
    if (!(await write(labels.filter((l) => l.id !== label.id)))) return;
    if (draft?.id === label.id) draft = null;
    await store.refresh();

    const note =
      carried.length > 0
        ? `${plural(carried.length)} no longer ${carried.length === 1 ? 'carries' : 'carry'} it. No files were touched.`
        : undefined;
    store.toast(`${label.name} deleted`, 'good', note, {
      label: 'Undo',
      run: async () => {
        const back = [...store.labels];
        back.splice(at, 0, label);
        const feeds = (store.settings?.feeds ?? []).map((f) =>
          fed.includes(f.id) ? { ...f, label: label.id } : f
        );
        if (!(await store.patchSettings({ labels: back, feeds }, 'that label'))) return;
        if (carried.length > 0) await api.setLabel(carried, label.id).catch(() => {});
        await store.refresh();
      }
    });
  }

  function showTorrents(label: Label) {
    store.clearFilters();
    store.labelFilter = label.id;
    store.view = 'torrents';
  }
</script>

<section class="view">
  <header class="masthead">
    <div>
      <h1>Labels</h1>
      <p>
        A label groups torrents so you can find them and act on them together. A torrent carries
        one label at most. A label can have its own folder, its own seeding limits, and trackers
        whose torrents get it without being asked.
      </p>
    </div>
  </header>

  {#if labels.length === 0}
    <div class="none">
      <Icon name="tag" size={22} stroke={1.4} />
      <div>
        <h2>No labels yet</h2>
        <p>
          Make one, then give it to torrents from the add sheet or by right-clicking them in the
          list. The sidebar can then show just the torrents that carry it.
        </p>
      </div>
    </div>
  {/if}

  <ul class="labels" bind:this={list}>
    {#each labels as label (label.id)}
      {@const count = store.labelCounts.get(label.id) ?? 0}
      {@const limits = limitNotes(label)}
      <li class="card" data-label={label.id}>
        <div class="card-head">
          <input
            class="label-name"
            value={label.name}
            onchange={(e) => rename(label, e.currentTarget)}
            aria-label="Label name"
          />
          <span class="tally num">{plural(count)}</span>
        </div>

        <p class="card-meta">
          {#if label.download_dir}
            saves to <span class="strong" title={label.download_dir}>{label.download_dir}</span>
          {:else}
            saves to the usual folder
          {/if}
          {#each limits as limit (limit)}
            <span class="dot">·</span>
            {limit}
          {/each}
          {#if label.tracker_hosts.length > 0}
            <span class="dot">·</span>
            given to new torrents from
            <span class="strong">{label.tracker_hosts.join(', ')}</span>
          {/if}
        </p>

        {#if draft && draft.id === label.id}
          <div class="edit">
            <div class="line">
              <span class="what">Save new torrents to</span>
              <span class="path">{draft.download_dir || 'The usual download folder'}</span>
              {#if draft.download_dir}
                <button class="btn ghost" onclick={() => draft && (draft.download_dir = '')}>
                  Use the usual
                </button>
              {/if}
              <button class="btn" onclick={chooseFolder}>Choose…</button>
            </div>
            <p class="aside">
              Used when a torrent is added with this label. Giving the label to a torrent that is
              already in your list leaves its files where they are{draft.download_dir
                ? ', and offers to move them here'
                : ''}.
            </p>

            <div class="line">
              <span class="what">Stop seeding at ratio</span>
              <div class="segments" role="group" aria-label="Ratio limit">
                {#each rules as rule (rule.key)}
                  <button
                    class={{ on: draft.ratioRule === rule.key }}
                    aria-pressed={draft.ratioRule === rule.key}
                    onclick={() => draft && (draft.ratioRule = rule.key)}
                  >
                    {rule.ratio}
                  </button>
                {/each}
              </div>
              {#if draft.ratioRule === 'own'}
                <span class="rate">
                  <input
                    type="number"
                    min="0"
                    step="0.1"
                    bind:value={draft.ratio}
                    aria-label="Upload ratio to stop seeding at"
                  />
                  <span class="unit">ratio</span>
                </span>
              {:else if draft.ratioRule === 'usual'}
                <span class="now">{usualRatio} right now</span>
              {/if}
            </div>

            <div class="line">
              <span class="what">Stop seeding after</span>
              <div class="segments" role="group" aria-label="Time limit">
                {#each rules as rule (rule.key)}
                  <button
                    class={{ on: draft.timeRule === rule.key }}
                    aria-pressed={draft.timeRule === rule.key}
                    onclick={() => draft && (draft.timeRule = rule.key)}
                  >
                    {rule.time}
                  </button>
                {/each}
              </div>
              {#if draft.timeRule === 'own'}
                <span class="rate">
                  <input
                    type="number"
                    min="0"
                    step="0.5"
                    bind:value={draft.hours}
                    aria-label="Hours to seed for"
                  />
                  <span class="unit">hours</span>
                </span>
              {:else if draft.timeRule === 'usual'}
                <span class="now">{usualTime} right now</span>
              {/if}
            </div>
            <p class="aside">
              As usual follows the limits in Settings. Never keeps these torrents seeding even
              when Settings has a limit.
            </p>

            <label class="line">
              <span class="what">Trackers</span>
              <input
                class="wide"
                bind:value={draft.hosts}
                spellcheck="false"
                placeholder="tracker.example.org, another.example.net"
              />
            </label>
            {#if suggested.length > 0}
              <div class="suggest">
                <span>In your list:</span>
                {#each suggested as host (host)}
                  <button class="chip" title="Add {host}" onclick={() => addHost(host)}>
                    <Icon name="plus" size={10} stroke={2.2} />{host}
                  </button>
                {/each}
              </div>
            {/if}
            <p class="aside">
              A new torrent that comes with a tracker on one of these hosts gets this label,
              unless you pick another. Ports and paths do not matter. Trackers added from your
              packs do not count.
            </p>

            {#if problem}
              <p class="error"><Icon name="alert" size={13} />{problem}</p>
            {/if}
            <div class="actions">
              <span class="grow"></span>
              <button class="btn ghost" onclick={() => (draft = null)}>Cancel</button>
              <button class="btn primary" disabled={problem !== null} onclick={saveEditor}>
                Save label
              </button>
            </div>
          </div>
        {:else}
          <div class="actions">
            <button class="btn" onclick={() => openEditor(label)}>
              <Icon name="sliders" size={13} /> Edit
            </button>
            <button class="btn" disabled={count === 0} onclick={() => showTorrents(label)}>
              <Icon name="inbox" size={13} /> Show its torrents
            </button>
            <span class="grow"></span>
            <button
              class="btn danger"
              onclick={() => remove(label)}
              title="Delete the label. Its torrents and their files stay."
              aria-label="Delete the label {label.name}"
            >
              <Icon name="trash" size={13} />
            </button>
          </div>
        {/if}
      </li>
    {/each}
  </ul>

  <button class="new" onclick={addLabel}>
    <Icon name="plus" size={15} stroke={2} />
    New label
  </button>
</section>

<style>
  .view {
    flex: 1;
    min-width: 0;
    overflow-y: auto;
    padding: 24px 28px 40px;
    background: var(--ground);
  }

  .view > * { max-width: 900px; }

  .masthead { max-width: 62ch; margin-bottom: 20px; }

  h1 {
    margin: 0 0 6px;
    font-size: 18px;
    font-weight: 600;
    letter-spacing: -0.01em;
  }

  .masthead p {
    margin: 0;
    font-size: 12.5px;
    line-height: 1.6;
    color: var(--ink-faint);
  }

  .none {
    display: flex;
    gap: 14px;
    padding: 18px;
    margin-bottom: 14px;
    border: 1px dashed var(--line);
    border-radius: var(--r-lg);
    color: var(--ink-faint);
  }

  .none h2 {
    margin: 0 0 4px;
    font-size: 13px;
    font-weight: 600;
    color: var(--ink);
  }

  .none p {
    margin: 0;
    max-width: 56ch;
    font-size: 12px;
    line-height: 1.6;
  }

  .labels {
    list-style: none;
    margin: 0 0 14px;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 10px;
  }

  .card {
    padding: 13px 15px;
    border: 1px solid var(--line-soft);
    border-radius: var(--r-lg);
    background: var(--surface);
  }

  .card-head {
    display: flex;
    align-items: center;
    gap: 16px;
  }

  .label-name {
    flex: 1;
    min-width: 0;
    height: 26px;
    padding: 0 6px;
    margin-left: -6px;
    border: 1px solid transparent;
    border-radius: var(--r-sm);
    background: transparent;
    font-size: 13.5px;
    font-weight: 600;
    -webkit-user-select: text;
    user-select: text;
  }

  .label-name:hover { border-color: var(--line-soft); }
  .label-name:focus { outline: none; border-color: var(--accent); background: var(--ground); }

  .tally {
    flex: none;
    font-size: 11.5px;
    color: var(--ink-faint);
  }

  .card-meta {
    margin: 5px 0 0;
    font-size: 11.5px;
    line-height: 1.55;
    color: var(--ink-faint);
    overflow-wrap: anywhere;
  }

  .dot { opacity: 0.5; margin: 0 5px; }
  .strong { color: var(--ink-dim); }

  .actions {
    display: flex;
    align-items: center;
    gap: 7px;
    margin-top: 12px;
  }

  .grow { flex: 1; }

  .edit {
    display: flex;
    flex-direction: column;
    gap: 9px;
    margin-top: 12px;
  }

  .line {
    display: flex;
    align-items: center;
    gap: 10px;
    min-height: 28px;
    font-size: 12px;
  }

  .what {
    flex: none;
    width: 150px;
    color: var(--ink-dim);
  }

  .path {
    flex: 1;
    min-width: 0;
    color: var(--ink-faint);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .aside {
    margin: -3px 0 4px 160px;
    max-width: 60ch;
    font-size: 11.5px;
    line-height: 1.5;
    color: var(--ink-faint);
  }

  .now { color: var(--ink-faint); font-size: 11.5px; }

  .segments {
    flex: none;
    display: flex;
    gap: 2px;
    padding: 2px;
    border-radius: var(--r-md);
    background: var(--ground);
  }

  .segments button {
    height: 24px;
    padding: 0 11px;
    border: 0;
    border-radius: var(--r-sm);
    background: transparent;
    color: var(--ink-faint);
    font-size: 12px;
  }

  .segments button.on {
    background: var(--raised);
    color: var(--ink);
  }

  .rate {
    flex: none;
    display: flex;
    align-items: center;
    gap: 7px;
    height: 28px;
    padding: 0 10px 0 4px;
    border: 1px solid var(--line);
    border-radius: var(--r-md);
    background: var(--ground);
  }

  .rate:focus-within { border-color: var(--accent); }

  .rate input {
    width: 64px;
    height: 100%;
    border: 0;
    background: transparent;
    text-align: right;
    font-size: 12.5px;
    font-variant-numeric: tabular-nums;
    -webkit-user-select: text;
    user-select: text;
  }

  .rate input:focus { outline: none; }
  .rate input::-webkit-outer-spin-button,
  .rate input::-webkit-inner-spin-button { appearance: none; margin: 0; }

  .unit { font-size: 11.5px; color: var(--ink-faint); }

  .wide {
    flex: 1;
    min-width: 0;
    height: 28px;
    padding: 0 10px;
    border: 1px solid var(--line-soft);
    border-radius: var(--r-md);
    background: var(--ground);
    font-size: 12px;
    -webkit-user-select: text;
    user-select: text;
  }

  .wide:focus { outline: none; border-color: var(--accent); }

  .suggest {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 5px;
    margin: -2px 0 0 160px;
    font-size: 11px;
    color: var(--ink-faint);
  }

  .chip {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    height: 21px;
    padding: 0 8px 0 6px;
    border: 1px solid var(--line);
    border-radius: 99px;
    background: transparent;
    color: var(--ink-dim);
    font-size: 10.5px;
  }

  .chip:hover { color: var(--ink); border-color: var(--accent); }

  .error {
    display: flex;
    align-items: flex-start;
    gap: 7px;
    margin: 0;
    padding: 8px 10px;
    border-radius: var(--r-md);
    background: var(--alarm-wash);
    color: var(--alarm);
    font-size: 11.5px;
    line-height: 1.5;
  }

  .btn {
    flex: none;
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
    white-space: nowrap;
    transition: color var(--fast) var(--ease), border-color var(--fast) var(--ease);
  }

  .btn:hover:not(:disabled) { color: var(--ink); border-color: var(--ink-faint); }
  .btn:disabled { opacity: 0.45; cursor: not-allowed; }
  .btn.ghost { background: transparent; }
  .btn.danger:hover:not(:disabled) { background: var(--alarm); border-color: var(--alarm); color: #fff; }

  .btn.primary {
    border-color: transparent;
    background: var(--accent);
    color: var(--accent-ink);
    font-weight: 550;
  }

  .btn.primary:hover:not(:disabled) { filter: brightness(1.08); }

  .new {
    display: inline-flex;
    align-items: center;
    gap: 7px;
    height: 32px;
    padding: 0 14px;
    border: 1px dashed var(--line);
    border-radius: var(--r-md);
    background: transparent;
    color: var(--ink-dim);
    font-size: 12.5px;
  }

  .new:hover { color: var(--ink); border-color: var(--accent); }
</style>
