import { describe, expect, it } from 'vitest';
import { hostsOf, remoteAddress, remoteLine, remoteReady, tooShort } from './remote';
import type { RemoteSettings, RemoteStatus } from './types';

const settings = (patch: Partial<RemoteSettings> = {}): RemoteSettings => ({
  enabled: false,
  port: 8073,
  username: '',
  allow_lan: false,
  hosts: [],
  ...patch
});

const status = (patch: Partial<RemoteStatus> = {}): RemoteStatus => ({
  listening: false,
  since: null,
  problem: null,
  has_password: false,
  port: null,
  lan: false,
  addresses: [],
  ...patch
});

describe('remote control', () => {
  it('is ready once it has a username and a password', () => {
    expect(remoteReady(settings(), status())).toBe(false);
    expect(remoteReady(settings({ username: 'ada' }), status())).toBe(false);
    expect(remoteReady(settings({ username: '  ' }), status({ has_password: true }))).toBe(false);
    expect(remoteReady(settings({ username: 'ada' }), status({ has_password: true }))).toBe(true);
  });

  it('takes a password of eight characters or more', () => {
    expect(tooShort('')).toBe(false);
    expect(tooShort('seven77')).toBe(true);
    expect(tooShort('eight888')).toBe(false);
  });

  it('reads a list of host names typed with commas or spaces', () => {
    expect(hostsOf(' nas.local, greenhouse.example.org  10.0.0.2 ,')).toEqual([
      'nas.local',
      'greenhouse.example.org',
      '10.0.0.2'
    ]);
    expect(hostsOf('')).toEqual([]);
  });

  it('says whether it is listening, since when, or why not', () => {
    const noon = new Date(2026, 5, 1, 12, 0);
    const since = Math.floor(new Date(2026, 5, 1, 9, 30).getTime() / 1000);
    const time = new Date(since * 1000).toLocaleTimeString(undefined, {
      hour: 'numeric',
      minute: '2-digit'
    });

    expect(remoteLine(settings(), status(), false)).toEqual({ text: 'Off. Nothing is listening.' });
    expect(remoteLine(settings(), status(), true).text).toBe(
      'Set a username and a password and it is switched on.'
    );

    const on = settings({ enabled: true, username: 'ada' });
    const up = status({ listening: true, since, port: 8073, has_password: true });
    expect(remoteLine(on, up, false, noon)).toEqual({
      text: `Listening on port 8073 since ${time}, for this computer only.`,
      tone: 'good'
    });
    expect(remoteLine(on, { ...up, lan: true }, false, noon).text).toBe(
      `Listening on port 8073 since ${time}, for this computer and others on your network.`
    );
    // Started on an earlier day, it says which.
    const later = new Date(2026, 5, 3, 12, 0);
    expect(remoteLine(on, up, false, later).text).toMatch(/since .*1.*, /);

    const taken = status({
      has_password: true,
      problem: 'Port 8080 is in use by another program. Choose another port.'
    });
    expect(remoteLine(settings({ enabled: true, port: 8080 }), taken, false)).toEqual({
      text: 'Not listening. Port 8080 is in use by another program. Choose another port.',
      tone: 'bad'
    });
  });

  it('gives the address for this computer, and for others when they are allowed', () => {
    const local = remoteAddress(settings({ port: 9000 }), status());
    expect(local.address).toBe('http://127.0.0.1:9000');
    expect(local.hint).toMatch(/Host 127\.0\.0\.1 and port 9000/);
    expect(local.hint).not.toMatch(/another device/);

    const lan = settings({ enabled: true, allow_lan: true });
    const up = status({
      listening: true,
      port: 8073,
      lan: true,
      addresses: ['http://127.0.0.1:8073', 'http://192.168.1.20:8073']
    });
    expect(remoteAddress(lan, up).hint).toMatch(/such as http:\/\/192\.168\.1\.20:8073\./);
    const unknown = { ...up, addresses: ['http://127.0.0.1:8073'] };
    expect(remoteAddress(lan, unknown).hint).toMatch(/in place of 127\.0\.0\.1/);
  });
});
