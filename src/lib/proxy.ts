import type { ProxySettings, ProxyTest } from './types';

/** Whether there is enough of an address to save the proxy switched on. */
export function proxyReady(proxy: ProxySettings): boolean {
  return proxy.host.trim() !== '' && proxy.port >= 1 && proxy.port <= 65535;
}

/** A port as typed, or 0 for anything that is not one. */
export function portOf(text: string): number {
  const port = Number(text);
  return Number.isInteger(port) && port >= 1 && port <= 65535 ? port : 0;
}

/** What a test of the proxy found, in a sentence. */
export function proxyTestText(
  result: ProxyTest,
  proxy: ProxySettings
): { text: string; tone: 'good' | 'bad' } {
  const bad = (text: string) => ({ text, tone: 'bad' as const });
  switch (result.status) {
    case 'ok': {
      const took = result.ms === null ? 'Reachable.' : `Reachable in ${result.ms} ms.`;
      const hasLogin = proxy.username !== '' || proxy.password !== '';
      const login = result.asked_for_login
        ? ' It took the username and password.'
        : hasLogin
          ? ' It did not ask for the username and password.'
          : '';
      return { text: took + login, tone: 'good' };
    }
    case 'not_found':
      return bad('That host name could not be found.');
    case 'refused':
      return bad('Nothing is listening there. The connection was refused.');
    case 'unreachable':
      return bad('It could not be reached from this machine.');
    case 'no_reply':
      return bad('No answer within a few seconds.');
    case 'not_socks':
      return bad('Something answered there, but it is not a SOCKS5 proxy.');
    case 'login_refused':
      return bad('It is a SOCKS5 proxy, but it turned the username and password down.');
    case 'login_needed':
      return bad('It is a SOCKS5 proxy, and it wants a username and password.');
    default:
      return bad('It is a SOCKS5 proxy, but it wants a kind of login Greenhouse cannot give.');
  }
}
