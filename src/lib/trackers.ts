import type {
  BulkApplyResult,
  TrackerEditResult,
  TrackerHealth,
  TrackerProblem,
  TrackerStatus
} from './types';

const SCHEMES = ['http://', 'https://', 'udp://', 'ws://', 'wss://'];

/** Mirrors the engine-side parser so the add sheet can count as you type. */
export function parseTrackerBlob(blob: string): string[] {
  const seen = new Set<string>();
  const out: string[] = [];
  for (const raw of blob.split(/[\s,;]+/)) {
    const line = raw.trim();
    if (!line || line.startsWith('#')) continue;
    const lower = line.toLowerCase();
    if (!SCHEMES.some((s) => lower.startsWith(s))) continue;
    if (seen.has(lower)) continue;
    seen.add(lower);
    out.push(line);
  }
  return out;
}

/** What to tell someone after adding trackers to several torrents at once. */
export function bulkSummary(result: BulkApplyResult): {
  text: string;
  tone: 'good' | 'bad';
  detail?: string;
} {
  const torrents = (n: number) => (n === 1 ? '1 torrent' : `${n} torrents`);
  const notes: string[] = [];
  if (result.unchanged > 0) notes.push(`${torrents(result.unchanged)} already had them`);
  if (result.skipped_private > 0) {
    const keep = result.skipped_private === 1 ? 'torrent keeps its' : 'torrents keep their';
    notes.push(`${result.skipped_private} private ${keep} own trackers`);
  }
  if (result.failed > 0) {
    notes.push(`${torrents(result.failed)} could not be changed: ${result.error ?? 'no reason given'}`);
  }
  return {
    text: `Trackers added to ${torrents(result.changed)}`,
    tone: result.failed > 0 ? 'bad' : 'good',
    detail: notes.length > 0 ? notes.join(' · ') : undefined
  };
}

/** What a check of a pack found, and a caution when some did not answer. */
export function healthSummary(results: TrackerHealth[]): {
  text: string;
  hint?: string;
  /** How many to offer for removal. None when nothing answered at all. */
  removable: number;
} {
  const answered = results.filter((r) => r.status === 'answered').length;
  const silent = results.filter((r) => r.status === 'silent').length;
  const skipped = results.length - answered - silent;
  const unchecked = skipped > 0 ? ` · ${skipped} not checked` : '';

  if (silent === 0) {
    if (answered === 0) return { text: 'None of these could be checked', removable: 0 };
    return {
      text: `${answered === 1 ? 'It' : `All ${answered}`} answered${unchecked}`,
      removable: 0
    };
  }
  if (answered === 0) {
    return {
      text: `None answered${unchecked}`,
      hint: 'That is more often the connection than the trackers, so look there first.',
      removable: 0
    };
  }
  return {
    text: `${answered} answered, ${silent} did not${unchecked}`,
    hint: `One miss can be a busy tracker. Check again before removing ${silent === 1 ? 'it' : 'them'}.`,
    removable: silent
  };
}

export function uniqueTrackers(...lists: string[][]): string[] {
  const seen = new Set<string>();
  const out: string[] = [];
  for (const list of lists) {
    for (const raw of list) {
      const t = raw.trim();
      if (!t) continue;
      const key = t.toLowerCase();
      if (seen.has(key)) continue;
      seen.add(key);
      out.push(t);
    }
  }
  return out;
}

/** A tracker problem in a few words, as a row carries it. */
export function problemLabel(problem: TrackerProblem): string {
  if (problem.kind === 'unregistered') return 'not registered';
  if (problem.kind === 'rejected') return 'tracker refused';
  if (problem.kind === 'unused') return 'no usable tracker';
  return problem.tracker ? 'tracker not answering' : 'no tracker answering';
}

/** A tracker problem in full, with the tracker's message as it gave it. */
export function problemText(problem: TrackerProblem): string {
  if (problem.kind === 'unused') return sentence(problem.message);
  if (problem.kind === 'unreachable') {
    return problem.tracker
      ? `${problem.tracker} does not answer: ${problem.message}`
      : sentence(problem.message);
  }
  return `${problem.tracker ?? 'Its tracker'} says: ${problem.message}`;
}

/** What a tracker problem usually means, for someone deciding what to do. */
export function problemAdvice(problem: TrackerProblem): string {
  if (problem.kind === 'unregistered') {
    return 'The tracker does not know this torrent. It may have been removed there, or the address may carry an old passkey.';
  }
  if (problem.kind === 'rejected') {
    return 'The tracker turned the announce down. Until it accepts one, it sends no peers.';
  }
  if (problem.kind === 'unused') {
    return 'Give it an HTTP tracker, or turn off "Use nothing but the proxy" in Settings.';
  }
  return 'When this shows on many torrents at once, look at the connection before the trackers.';
}

/** How a tracker's last announce went, in a few words. A refusal is quoted as given. */
export function statusText(status: TrackerStatus): string {
  switch (status.status) {
    case 'working':
      return 'Working';
    case 'rejected':
      if (status.unregistered) return `Not registered here: ${status.message}`;
      return status.message ?? 'Turned down';
    case 'silent':
      return sentence(status.message ?? 'no reply');
    case 'unused':
      return 'Not used';
    default:
      return 'Not tried yet';
  }
}

/** The seeders and leechers a tracker counted, when it gave any. */
export function countsText(status: TrackerStatus): string | null {
  if (status.seeders === null || status.leechers === null) return null;
  const seeders = status.seeders === 1 ? '1 seeder' : `${status.seeders} seeders`;
  const leechers = status.leechers === 1 ? '1 leecher' : `${status.leechers} leechers`;
  return `${seeders} · ${leechers}`;
}

/** What to tell someone after rewriting or removing a tracker across torrents. */
export function editSummary(
  result: TrackerEditResult,
  removed: boolean
): { text: string; tone: 'good' | 'bad' | 'info'; detail?: string } {
  const torrents = (n: number) => (n === 1 ? '1 torrent' : `${n} torrents`);
  const notes: string[] = [];
  if (result.skipped.length > 0) {
    const first = result.skipped[0];
    notes.push(`${torrents(result.skipped.length)} left alone: ${first.name}, ${first.reason}`);
  }
  if (result.failed.length > 0) {
    const first = result.failed[0];
    const kept = result.failed.length === 1 ? 'keeps its trackers' : 'keep their trackers';
    notes.push(`${torrents(result.failed.length)} ${kept}: ${first.name}, ${first.reason}`);
  }
  const done = removed ? 'Tracker removed from' : 'Tracker address changed in';
  return {
    text: result.changed > 0 ? `${done} ${torrents(result.changed)}` : 'No trackers were changed',
    tone: result.failed.length > 0 ? 'bad' : result.changed > 0 ? 'good' : 'info',
    detail: notes.length > 0 ? notes.join(' · ') : undefined
  };
}

function sentence(text: string): string {
  return text.charAt(0).toUpperCase() + text.slice(1);
}
