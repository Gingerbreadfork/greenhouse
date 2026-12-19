<script lang="ts">
  import { onDestroy } from 'svelte';
  import { listen } from '@tauri-apps/api/event';
  import Sheet from './Sheet.svelte';
  import Icon from './Icon.svelte';
  import { api } from '../api';
  import { store } from '../store.svelte';
  import { editSummary } from '../trackers';
  import type { TorrentRow, TrackerEdit, TrackerEditPreview, TrackerEditResult } from '../types';

  let {
    torrents,
    onclose
  }: {
    /** The torrents to look through. Null is every torrent in the list. */
    torrents: TorrentRow[] | null;
    onclose: () => void;
  } = $props();

  /** How long typing has to pause before the preview is asked for. */
  const PAUSE = 180;

  let removing = $state(false);
  let find = $state('');
  let replace = $state('');
  let applying = $state(false);
  let progress = $state.raw<{ done: number; total: number } | null>(null);
  /** What was done, kept on show when some torrents were left as they were. */
  let report = $state.raw<{ said: string; result: TrackerEditResult } | null>(null);

  // Tracker addresses hold no spaces, so any typed around the text are slips.
  const edit = $derived<TrackerEdit>({
    ids: torrents ? torrents.map((t) => t.id) : null,
    remove: removing,
    find: find.trim(),
    replace: removing ? '' : replace.trim()
  });
  const ready = $derived(edit.find.length > 0 && (removing || edit.replace.length > 0));
  const key = $derived(JSON.stringify(edit));

  /** The last preview that came back, with the edit it was for. */
  let fetched = $state.raw<{ key: string; preview?: TrackerEditPreview; error?: string } | null>(
    null
  );
  const current = $derived(ready && fetched?.key === key ? fetched : null);
  const preview = $derived(current?.preview ?? null);
  const nothing = $derived(preview !== null && preview.torrents === 0);

  // Asked again whenever the edit changes, once typing has paused.
  $effect(() => {
    if (!ready) return;
    const [asked, wanted] = [key, edit];
    const timer = setTimeout(() => {
      api
        .previewTrackerEdit(wanted)
        .then((found) => (fetched = { key: asked, preview: found }))
        .catch((e) => (fetched = { key: asked, error: String(e) }));
    }, PAUSE);
    return () => clearTimeout(timer);
  });

  const plural = (n: number, one: string, many = `${one}s`) => `${n} ${n === 1 ? one : many}`;

  /** The sheet was closed while torrents were still being changed. */
  let hidden = false;
  onDestroy(() => (hidden = true));

  async function apply() {
    if (!preview || nothing || applying) return;
    applying = true;
    progress = { done: 0, total: preview.torrents };
    const unlisten = await listen<{ done: number; total: number }>(
      'greenhouse://tracker-edit',
      (event) => (progress = event.payload)
    );
    try {
      const result = await api.editTrackers(edit);
      const said = editSummary(result, removing);
      if (!hidden && result.skipped.length + result.failed.length > 0) {
        // Too much for a notification, so it is listed here until dismissed.
        report = { said: said.text, result };
        void store.refresh();
      } else {
        store.toast(said.text, said.tone, said.detail);
        if (!hidden) onclose();
      }
    } catch (e) {
      store.toast('Could not change the trackers', 'bad', String(e));
      applying = false;
      progress = null;
    } finally {
      unlisten();
    }
  }
</script>

<Sheet
  title={removing ? 'Remove a tracker' : 'Replace a tracker address'}
  subtitle={torrents === null
    ? 'In every torrent'
    : torrents.length === 1
      ? torrents[0].name
      : `In the ${torrents.length} torrents selected`}
  width={600}
  {onclose}
>
  {#if report}
    <div class="report" role="status">
      <p class="said"><strong>{report.said}.</strong></p>
      {#if report.result.failed.length > 0}
        <p class="heading">
          <Icon name="alert" size={12} />
          {plural(report.result.failed.length, 'torrent')} could not be changed and
          {report.result.failed.length === 1 ? 'keeps its' : 'keep their'} trackers
        </p>
        <ul>
          {#each report.result.failed as note, i (i)}
            <li><span class="name" title={note.name}>{note.name}</span> {note.reason}</li>
          {/each}
        </ul>
      {/if}
      {#if report.result.skipped.length > 0}
        <p class="heading">
          {plural(report.result.skipped.length, 'torrent')} with a match
          {report.result.skipped.length === 1 ? 'was' : 'were'} left alone
        </p>
        <ul>
          {#each report.result.skipped as note, i (i)}
            <li><span class="name" title={note.name}>{note.name}</span> {note.reason}</li>
          {/each}
        </ul>
      {/if}
    </div>
  {:else}
    <div class="segments" role="group" aria-label="What to do">
      <button class={{ on: !removing }} aria-pressed={!removing} onclick={() => (removing = false)}>
        Replace text
      </button>
      <button class={{ on: removing }} aria-pressed={removing} onclick={() => (removing = true)}>
        Remove the tracker
      </button>
    </div>

    <label class="field">
      <span class="what">{removing ? 'Trackers containing' : 'Find'}</span>
      <input
        bind:value={find}
        spellcheck="false"
        autocomplete="off"
        placeholder={removing ? 'tracker.example.org' : '/oldpasskey/announce'}
        disabled={applying}
        data-autofocus
      />
    </label>
    {#if !removing}
      <label class="field">
        <span class="what">Replace with</span>
        <input
          bind:value={replace}
          spellcheck="false"
          autocomplete="off"
          placeholder="/newpasskey/announce"
          disabled={applying}
        />
      </label>
    {/if}
    <p class="aside">
      {#if removing}
        Every tracker whose address contains this text is taken off, whole. Type a host to remove
        it everywhere, or a full address to remove just that one.
      {:else}
        The text is matched as written, capitals included, anywhere in a tracker address. That
        covers a changed passkey and a tracker that has moved to a new host.
      {/if}
    </p>

    <div class="preview" aria-live="polite">
      {#if !ready}
        <p class="quiet">
          {removing
            ? 'Type part of a tracker address to see which torrents have it.'
            : 'Type what to look for and what to put in its place to see what would change.'}
        </p>
      {:else if current?.error}
        <p class="quiet bad">{current.error}</p>
      {:else if !preview}
        <p class="quiet">Looking through your torrents…</p>
      {:else}
        {#if nothing}
          <p class="said">
            <strong>Nothing would change.</strong>
            {preview.skipped.length > 0
              ? 'No torrent can take this edit.'
              : 'No tracker address contains that text.'}
          </p>
        {:else}
          <p class="said">
            <strong>
              {plural(preview.trackers, 'tracker')} in {plural(preview.torrents, 'torrent')}
              would {removing ? 'be removed' : 'change'}.
            </strong>
            {#if preview.private > 0}
              <span class="flag">
                <Icon name="lock" size={12} />
                {preview.private === preview.torrents
                  ? preview.private === 1
                    ? 'It is private.'
                    : 'All of them are private.'
                  : `${preview.private} of them ${preview.private === 1 ? 'is' : 'are'} private.`}
                This is your edit to make, so {preview.private === 1 ? 'it is' : 'they are'} included.
              </span>
            {/if}
            {#if preview.bare > 0}
              <span class="flag">
                {plural(preview.bare, 'torrent')} would be left with no tracker
                {store.proxy.only ? 'and, with DHT off, no way to find peers.' : 'and rely on DHT.'}
              </span>
            {/if}
          </p>
          <ul class="examples">
            {#each preview.examples as example, i (i)}
              <li>
                <span class="name" title={example.name}>{example.name}</span>
                <span class={['before', { gone: example.after === null }]}>{example.before}</span>
                {#if example.after !== null}
                  <span class="after">{example.after}</span>
                {/if}
              </li>
            {/each}
            {#if preview.trackers > preview.examples.length}
              <li class="more">and {preview.trackers - preview.examples.length} more</li>
            {/if}
          </ul>
        {/if}
        {#if preview.skipped.length > 0}
          <div class="skipped">
            <p>
              <Icon name="alert" size={12} />
              {plural(preview.skipped.length, 'torrent')} with a match would be left as
              {preview.skipped.length === 1 ? 'it is' : 'they are'}:
            </p>
            <ul>
              {#each preview.skipped.slice(0, 4) as note, i (i)}
                <li><span class="name" title={note.name}>{note.name}</span> {note.reason}</li>
              {/each}
              {#if preview.skipped.length > 4}
                <li class="more">and {preview.skipped.length - 4} more</li>
              {/if}
            </ul>
          </div>
        {/if}
      {/if}
    </div>

  {/if}

  {#if progress && !report}
    <div
      class="progress"
      role="progressbar"
      aria-label="Torrents changed"
      aria-valuemin={0}
      aria-valuemax={progress.total}
      aria-valuenow={progress.done}
    >
      <i style:width="{progress.total ? (progress.done / progress.total) * 100 : 0}%"></i>
    </div>
  {/if}

  {#snippet footer()}
    {#if report}
      <span class="grow"></span>
      <button class="btn primary" onclick={onclose}>Done</button>
    {:else}
      <span class="count">
        {#if progress}
          {progress.done} of {progress.total} done
        {:else}
          Each torrent is taken out and put back in place. Nothing is checked or downloaded again.
        {/if}
      </span>
      <span class="grow"></span>
      <button class="btn ghost" onclick={onclose}>{applying ? 'Hide' : 'Cancel'}</button>
      <button
        class={['btn', removing ? 'danger' : 'primary']}
        disabled={applying || !preview || nothing}
        onclick={apply}
      >
        {#if applying}
          Changing…
        {:else if preview && !nothing}
          {removing ? 'Remove from' : 'Change'} {plural(preview.torrents, 'torrent')}
        {:else}
          {removing ? 'Remove' : 'Replace'}
        {/if}
      </button>
    {/if}
  {/snippet}
</Sheet>

<style>
  .segments {
    display: inline-flex;
    gap: 2px;
    padding: 2px;
    margin-bottom: 16px;
    border-radius: var(--r-md);
    background: var(--ground);
  }

  .segments button {
    height: 26px;
    padding: 0 12px;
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

  .field {
    display: flex;
    align-items: center;
    gap: 12px;
    margin-bottom: 8px;
    font-size: 12.5px;
  }

  .what {
    flex: none;
    width: 128px;
    color: var(--ink-dim);
  }

  .field input {
    flex: 1;
    min-width: 0;
    height: 30px;
    padding: 0 10px;
    border: 1px solid var(--line);
    border-radius: var(--r-md);
    background: var(--ground);
    font-family: var(--mono);
    font-size: 11.5px;
    -webkit-user-select: text;
    user-select: text;
  }

  .field input:focus { outline: none; border-color: var(--accent); }

  .aside {
    margin: 2px 0 16px 140px;
    font-size: 11.5px;
    line-height: 1.5;
    color: var(--ink-faint);
  }

  .preview {
    min-height: 92px;
    padding: 12px 14px;
    border: 1px solid var(--line-soft);
    border-radius: var(--r-md);
    background: var(--ground);
  }

  .quiet {
    margin: 0;
    font-size: 12px;
    line-height: 1.5;
    color: var(--ink-faint);
  }

  .quiet.bad { color: var(--alarm); }

  .said {
    margin: 0;
    font-size: 12px;
    line-height: 1.55;
    color: var(--ink-dim);
  }

  .said strong { font-weight: 600; color: var(--ink); }

  .flag {
    display: flex;
    align-items: baseline;
    gap: 6px;
    margin-top: 3px;
  }

  .flag :global(svg) { align-self: center; color: var(--ink-faint); }

  .examples,
  .skipped ul {
    list-style: none;
    margin: 10px 0 0;
    padding: 0;
  }

  .examples li {
    display: grid;
    gap: 1px;
    padding: 7px 0;
    border-top: 1px solid var(--line-soft);
    font-size: 11px;
    line-height: 1.5;
  }

  .name {
    color: var(--ink-dim);
    font-size: 11.5px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .before,
  .after {
    font-family: var(--mono);
    overflow-wrap: anywhere;
    -webkit-user-select: text;
    user-select: text;
  }

  .before { color: var(--ink-faint); }
  .before.gone { color: var(--alarm); text-decoration: line-through; }
  .after { color: var(--ink); }
  .after::before { content: '→ '; color: var(--ink-faint); }

  .examples .more,
  .skipped .more { color: var(--ink-faint); }

  .skipped {
    margin-top: 10px;
    padding-top: 10px;
    border-top: 1px solid var(--line-soft);
    font-size: 11.5px;
    line-height: 1.5;
    color: var(--ink-faint);
  }

  .skipped p {
    display: flex;
    align-items: center;
    gap: 6px;
    margin: 0;
    color: var(--ink-dim);
  }

  .skipped p :global(svg) { color: var(--alarm); }
  .skipped ul { margin-top: 4px; }
  .skipped li { overflow-wrap: anywhere; }

  .skipped .name {
    display: inline-block;
    max-width: 24ch;
    margin-right: 4px;
    vertical-align: bottom;
  }

  .report {
    font-size: 11.5px;
    line-height: 1.5;
    color: var(--ink-faint);
  }

  .report .heading {
    display: flex;
    align-items: center;
    gap: 6px;
    margin: 14px 0 4px;
    color: var(--ink-dim);
  }

  .report .heading :global(svg) { color: var(--alarm); }

  .report ul {
    list-style: none;
    max-height: 190px;
    margin: 0;
    padding: 8px 12px;
    border: 1px solid var(--line-soft);
    border-radius: var(--r-md);
    background: var(--ground);
    overflow-y: auto;
  }

  .report li { overflow-wrap: anywhere; }

  .report .name {
    display: inline-block;
    max-width: 28ch;
    margin-right: 4px;
    vertical-align: bottom;
  }

  .progress {
    height: 3px;
    margin-top: 12px;
    border-radius: 3px;
    background: var(--surface-hi);
    overflow: hidden;
  }

  .progress i {
    display: block;
    height: 100%;
    background: var(--accent);
    transition: width var(--fast) var(--ease);
  }

  .count {
    font-size: 11.5px;
    color: var(--ink-faint);
  }

  .grow { flex: 1; }

  .btn {
    flex: none;
    height: 30px;
    padding: 0 14px;
    border-radius: var(--r-md);
    border: 1px solid transparent;
    font-size: 12.5px;
    font-weight: 550;
  }

  .btn.ghost {
    border-color: var(--line);
    background: transparent;
    color: var(--ink-dim);
  }

  .btn.ghost:hover { color: var(--ink); border-color: var(--ink-faint); }

  .btn.primary { background: var(--accent); color: var(--accent-ink); }
  .btn.primary:hover:not(:disabled) { filter: brightness(1.08); }
  .btn.danger { background: var(--alarm); color: #fff; }
  .btn.danger:hover:not(:disabled) { filter: brightness(1.08); }
  .btn:disabled { opacity: 0.5; cursor: not-allowed; }
</style>
