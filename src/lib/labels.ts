import type { Label } from './types';

/** Stands in for a label id where torrents with no label are meant. */
export const NO_LABEL = '';

/**
 * The host a tracker address names, in lower case, whatever its scheme, port
 * or path. Mirrors the engine, so the add sheet picks the label it will.
 */
export function trackerHostKey(address: string): string | null {
  const rest = address.trim().replace(/^[^/?#]*:\/\//, '');
  const authority = rest.split(/[/?#]/)[0].split('@').pop() ?? '';
  let host: string;
  if (authority.startsWith('[')) host = authority.slice(1).split(']')[0];
  else if (authority.split(':').length > 2) host = authority;
  else host = authority.split(':')[0];
  host = host.replace(/\.+$/, '').toLowerCase();
  return host || null;
}

/** The hosts typed into a field, separated by commas or spaces, each once. */
export function parseHosts(text: string): string[] {
  const hosts = text
    .split(/[\s,;]+/)
    .map(trackerHostKey)
    .filter((host): host is string => host !== null);
  return [...new Set(hosts)];
}

/** The first label that lists the host of one of these trackers. */
export function labelForTrackers(labels: Label[], trackers: string[]): Label | null {
  const hosts = new Set(trackers.map(trackerHostKey));
  return labels.find((label) => label.tracker_hosts.some((host) => hosts.has(host))) ?? null;
}

/** A name as it would be kept, or why a label cannot be called that. */
export function checkLabelName(
  labels: Label[],
  id: string,
  typed: string
): { name: string } | { problem: string } {
  const name = typed.trim();
  if (!name) return { problem: 'A label needs a name.' };
  const lower = name.toLowerCase();
  if (labels.some((label) => label.id !== id && label.name.trim().toLowerCase() === lower)) {
    return { problem: `There is already a label called ${name}.` };
  }
  return { name };
}

/** A name no label has yet, numbered when the plain one is taken. */
export function freeLabelName(labels: Label[], wanted = 'New label'): string {
  const taken = new Set(labels.map((label) => label.name.toLowerCase()));
  let name = wanted;
  for (let n = 2; taken.has(name.toLowerCase()); n += 1) name = `${wanted} ${n}`;
  return name;
}

/** A label's own seeding limits in words, leaving out the ones it does not set. */
export function limitNotes(label: Label): string[] {
  const notes: string[] = [];
  const ratio = label.seed_ratio_limit;
  if (ratio !== null) notes.push(ratio > 0 ? `seeds to ratio ${ratio}` : 'no ratio limit');
  const minutes = label.seed_time_limit_minutes;
  if (minutes !== null) {
    const hours = +(minutes / 60).toFixed(2);
    notes.push(minutes > 0 ? `seeds for ${hours} ${hours === 1 ? 'hour' : 'hours'}` : 'no time limit');
  }
  return notes;
}
