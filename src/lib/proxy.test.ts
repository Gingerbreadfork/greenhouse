import { describe, expect, it } from 'vitest';
import { portOf, proxyReady, proxyTestText } from './proxy';
import type { ProxySettings, ProxyTest } from './types';

const open: ProxySettings = {
  enabled: true,
  host: '127.0.0.1',
  port: 9050,
  username: '',
  password: '',
  only: false
};
const locked: ProxySettings = { ...open, username: 'ada', password: 's3cret' };

const result = (status: ProxyTest['status'], asked = false, ms: number | null = null): ProxyTest => ({
  status,
  asked_for_login: asked,
  ms
});

describe('proxy address', () => {
  it('needs a host and a port to be switched on', () => {
    expect(proxyReady(open)).toBe(true);
    expect(proxyReady({ ...open, host: '  ' })).toBe(false);
    expect(proxyReady({ ...open, port: 0 })).toBe(false);
    expect(proxyReady({ ...open, port: 70000 })).toBe(false);
  });

  it('reads a port and nothing else', () => {
    expect(portOf('1080')).toBe(1080);
    expect(portOf('65535')).toBe(65535);
    for (const text of ['', '0', '65536', '10.5', '-1', 'socks']) expect(portOf(text)).toBe(0);
  });
});

describe('proxy test', () => {
  it('says a proxy answered, and what became of the login', () => {
    expect(proxyTestText(result('ok', false, 23), open)).toEqual({
      text: 'Reachable in 23 ms.',
      tone: 'good'
    });
    expect(proxyTestText(result('ok', true, 40), locked).text).toBe(
      'Reachable in 40 ms. It took the username and password.'
    );
    expect(proxyTestText(result('ok', false, 40), locked).text).toBe(
      'Reachable in 40 ms. It did not ask for the username and password.'
    );
  });

  it('tells apart the ways a proxy can fail', () => {
    const said = (status: ProxyTest['status']) => proxyTestText(result(status), locked);
    expect(said('refused').text).toMatch(/refused/);
    expect(said('not_found').text).toMatch(/host name could not be found/);
    expect(said('no_reply').text).toMatch(/No answer/);
    expect(said('unreachable').text).toMatch(/could not be reached/);
    expect(said('not_socks').text).toMatch(/not a SOCKS5 proxy/);
    expect(said('login_refused').text).toMatch(/turned the username and password down/);
    expect(said('login_needed').text).toMatch(/wants a username and password/);
    expect(said('login_unsupported').text).toMatch(/kind of login/);
    const all: ProxyTest['status'][] = [
      'refused',
      'not_found',
      'no_reply',
      'unreachable',
      'not_socks',
      'login_refused',
      'login_needed',
      'login_unsupported'
    ];
    expect(all.every((status) => said(status).tone === 'bad')).toBe(true);
    expect(new Set(all.map((status) => said(status).text)).size).toBe(all.length);
  });
});
