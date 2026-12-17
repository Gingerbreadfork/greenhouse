import type { RemoteSettings, RemoteStatus } from './types';

/** The port remote control listens on unless another is chosen. */
export const REMOTE_PORT = 8073;

/** The shortest password the backend takes. */
export const SHORTEST_PASSWORD = 8;

/** Whether remote control has what it needs to be switched on. */
export function remoteReady(remote: RemoteSettings, status: RemoteStatus): boolean {
  return remote.username.trim() !== '' && status.has_password;
}

/** Whether a password is too short to be taken. An empty one is no password at all. */
export function tooShort(password: string): boolean {
  return password !== '' && [...password].length < SHORTEST_PASSWORD;
}

/** The host names in a list typed with commas or spaces between them. */
export function hostsOf(text: string): string[] {
  return text
    .split(/[\s,]+/)
    .map((host) => host.trim())
    .filter(Boolean);
}

/** A moment as a time today, or with its date when it was another day. */
function when(seconds: number, now: Date): string {
  const at = new Date(seconds * 1000);
  const time = at.toLocaleTimeString(undefined, { hour: 'numeric', minute: '2-digit' });
  if (at.toDateString() === now.toDateString()) return time;
  return `${at.toLocaleDateString(undefined, { day: 'numeric', month: 'long' })}, ${time}`;
}

/** Whether remote control is listening, since when, or why not, in a sentence. */
export function remoteLine(
  remote: RemoteSettings,
  status: RemoteStatus,
  open: boolean,
  now = new Date()
): { text: string; tone?: 'good' | 'bad' } {
  if (status.listening) {
    const since = status.since === null ? '' : ` since ${when(status.since, now)}`;
    const reach = status.lan ? 'this computer and others on your network' : 'this computer only';
    return { text: `Listening on port ${status.port}${since}, for ${reach}.`, tone: 'good' };
  }
  if (remote.enabled) {
    return { text: `Not listening. ${status.problem ?? 'It has not started.'}`, tone: 'bad' };
  }
  if (open) return { text: 'Set a username and a password and it is switched on.' };
  return { text: 'Off. Nothing is listening.' };
}

/** What to tell a client to connect to, and how to reach it from elsewhere. */
export function remoteAddress(
  remote: RemoteSettings,
  status: RemoteStatus
): { address: string; hint: string } {
  const port = status.port ?? remote.port;
  const address = status.addresses[0] ?? `http://127.0.0.1:${port}`;
  const here = `Host 127.0.0.1 and port ${port} for a program on this computer, with qBittorrent as the kind of client.`;
  if (!remote.allow_lan) return { address, hint: here };
  const other = status.addresses[1];
  const elsewhere = other
    ? `From another device, this computer's address on your network, such as ${other}.`
    : "From another device, this computer's address on your network in place of 127.0.0.1.";
  return { address, hint: `${here} ${elsewhere}` };
}
