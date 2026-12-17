import type { RemoteSettings, RemoteStatus } from '../src/lib/types';

/** A port another program holds in the preview, as qBittorrent would. */
export const TAKEN_PORT = 8080;

/** The address the preview's computer has on its network. */
const NETWORK_ADDRESS = '192.168.1.20';

/** What the preview keeps of remote control besides its settings. */
export interface RemoteKept {
  hasPassword: boolean;
  /** When the listener came up, in seconds since 1970. */
  since: number | null;
}

/** Whether these settings have a listener up. */
function listens(remote: RemoteSettings, kept: RemoteKept): boolean {
  return remote.enabled && kept.hasPassword && remote.port !== TAKEN_PORT;
}

/** Starts or stops the preview's listener to match the settings. */
export function follow(remote: RemoteSettings, kept: RemoteKept, was?: RemoteSettings): RemoteKept {
  if (!listens(remote, kept)) return { ...kept, since: null };
  const moved = was?.port !== remote.port || was?.allow_lan !== remote.allow_lan;
  const since = kept.since === null || moved ? Math.floor(Date.now() / 1000) : kept.since;
  return { ...kept, since };
}

/** What the backend says of the listener. */
export function remoteStatusOf(remote: RemoteSettings, kept: RemoteKept): RemoteStatus {
  const listening = listens(remote, kept) && kept.since !== null;
  const addresses = [`http://127.0.0.1:${remote.port}`];
  if (remote.allow_lan) addresses.push(`http://${NETWORK_ADDRESS}:${remote.port}`);
  let problem: string | null = null;
  if (remote.enabled && !kept.hasPassword) problem = 'It has no password yet.';
  else if (remote.enabled && remote.port === TAKEN_PORT) {
    problem = `Port ${TAKEN_PORT} is in use by another program. Choose another port.`;
  }
  return {
    listening,
    since: listening ? kept.since : null,
    problem,
    has_password: kept.hasPassword,
    port: listening ? remote.port : null,
    lan: listening && remote.allow_lan,
    addresses: listening ? addresses : []
  };
}

/** What the backend makes of remote control settings it is asked to save. */
export function checkRemote(remote: RemoteSettings, kept: RemoteKept) {
  for (const host of remote.hosts) {
    if (!/^[a-z0-9._:[\]-]+$/i.test(host)) {
      throw new Error(`${host} is not a host name or an address.`);
    }
  }
  if (!remote.enabled) return;
  if (remote.username.trim() === '') {
    throw new Error('Remote control needs a username before it can be turned on.');
  }
  if (!kept.hasPassword) {
    throw new Error('Remote control needs a password before it can be turned on.');
  }
}

/** What the backend makes of a new password. */
export function checkPassword(password: string) {
  if ([...password].length < 8) throw new Error('A password needs at least 8 characters.');
}
