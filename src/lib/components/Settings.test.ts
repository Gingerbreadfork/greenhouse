import { fireEvent, render, screen } from '@testing-library/svelte';
import { tick } from 'svelte';
import { beforeAll, describe, expect, it, vi } from 'vitest';
import Settings from './Settings.svelte';
import { store } from '../store.svelte';
import { api } from '../api';
import { clock } from '../limits';

beforeAll(() => store.init());

describe('Settings', () => {
  it('offers the network interface picker on Linux only', () => {
    store.platform = 'linux';
    const linux = render(Settings);
    expect(screen.queryByLabelText('Network interface')).not.toBeNull();
    linux.unmount();

    store.platform = 'windows';
    const windows = render(Settings);
    expect(screen.queryByLabelText('Network interface')).toBeNull();
    windows.unmount();
  });

  it('takes the disk space to keep free in gigabytes', async () => {
    render(Settings);
    const field = screen.getByLabelText<HTMLInputElement>('Gigabytes of disk space to keep free');
    expect(field.value).toBe('1');

    await fireEvent.change(field, { target: { value: '2.5' } });
    await vi.waitFor(() => expect(store.settings?.min_free_space_mb).toBe(2560));

    // An amount that is not a whole number of megabytes reads back as typed.
    await fireEvent.change(field, { target: { value: '0.3' } });
    await vi.waitFor(() => expect(store.settings?.min_free_space_mb).toBe(307));
    await tick();
    expect(field.value).toBe('0.3');

    await fireEvent.change(field, { target: { value: '1e12' } });
    await vi.waitFor(() => expect(store.settings?.min_free_space_mb).toBe(0xffff_ffff));

    await fireEvent.change(field, { target: { value: '' } });
    await vi.waitFor(() => expect(store.settings?.min_free_space_mb).toBe(0));
  });

  it('offers to apply a blocklist that was downloaded again', async () => {
    store.settings!.blocklist_url = 'https://example.org/list.gz';
    vi.spyOn(api, 'restartEngine').mockResolvedValueOnce({
      bound_interface: null,
      proxy: { active: false, only: false },
      blocklist_active: true,
      warnings: []
    });
    await store.restartEngine();
    expect(store.engineStale).toBe(false);

    const now = Math.floor(Date.now() / 1000);
    vi.spyOn(api, 'blocklistStatus').mockResolvedValueOnce({
      active: true,
      updated_at: now - 60,
      loaded_at: now - 60,
      bytes: 1000
    });
    render(Settings);
    await vi.waitFor(() => expect(screen.getByText(/In use/)).toBeTruthy());
    expect(screen.queryByText('Apply now')).toBeNull();

    vi.spyOn(api, 'refreshBlocklist').mockResolvedValueOnce({
      active: true,
      updated_at: now,
      loaded_at: now - 60,
      bytes: 1000
    });
    await fireEvent.click(screen.getByText('Update now'));
    await vi.waitFor(() => expect(screen.getByText('Apply now')).toBeTruthy());
    store.settings!.blocklist_url = '';
  });

  describe('proxy', () => {
    const off = { enabled: false, host: '', port: 1080, username: '', password: '', only: false };
    const reset = async () => {
      await store.patchSettings({ proxy: off });
      store.proxy = { active: false, only: false };
      store.platform = 'linux';
      store.proxyOnlySupported = true;
    };
    const proxySwitch = () =>
      screen
        .getByText('Use a SOCKS5 proxy')
        .closest('.field')!
        .querySelector<HTMLInputElement>('input[role="switch"]')!;

    it('says what goes through the proxy and what does not', async () => {
      await reset();
      render(Settings);
      const hint = screen.getByText('Use a SOCKS5 proxy').closest('.field')!.textContent!;
      expect(hint).toMatch(/peers and to HTTP trackers go through it/);
      expect(hint).toMatch(
        /UDP trackers, DHT, local peer discovery and incoming\s+connections do not/
      );
      expect(hint).toMatch(/names are looked up on this machine/);
      expect(hint).not.toMatch(/hide|anonym/i);
      expect(screen.queryByLabelText('Proxy host')).toBeNull();
    });

    it('is switched on once it has an address', async () => {
      await reset();
      render(Settings);
      await fireEvent.click(proxySwitch());
      // Opened to be filled in, and not saved as on without an address.
      expect(store.settings?.proxy.enabled).toBe(false);
      expect(screen.getByText('Give its address and the proxy is switched on.')).toBeTruthy();

      await fireEvent.change(screen.getByLabelText('Proxy host'), { target: { value: ' 10.8.0.1 ' } });
      await vi.waitFor(() => expect(store.settings?.proxy.enabled).toBe(true));
      expect(store.settings?.proxy).toMatchObject({ host: '10.8.0.1', port: 1080 });
      expect(store.engineStale).toBe(true);

      await fireEvent.change(screen.getByLabelText('Proxy port'), { target: { value: '9050' } });
      await vi.waitFor(() => expect(store.settings?.proxy.port).toBe(9050));
    });

    it('saves a login only once it is whole, in a password field', async () => {
      await reset();
      await store.patchSettings({ proxy: { ...off, enabled: true, host: '10.8.0.1' } });
      const save = vi.spyOn(api, 'saveSettings');
      render(Settings);
      const password = screen.getByLabelText<HTMLInputElement>('Proxy password');
      expect(password.type).toBe('password');

      await fireEvent.input(screen.getByLabelText('Proxy username'), { target: { value: 'ada' } });
      await fireEvent.change(screen.getByLabelText('Proxy username'));
      expect(screen.getByText(/A login needs both/)).toBeTruthy();
      expect(save).not.toHaveBeenCalled();

      await fireEvent.input(password, { target: { value: 's3cret' } });
      await fireEvent.change(password);
      await vi.waitFor(() =>
        expect(store.settings?.proxy).toMatchObject({ username: 'ada', password: 's3cret' })
      );
      save.mockRestore();
    });

    it('tests the proxy as it is filled in and says how it went', async () => {
      await reset();
      await store.patchSettings({ proxy: { ...off, enabled: true, host: 'refused.example' } });
      const view = render(Settings);
      await fireEvent.click(screen.getByText('Test'));
      await vi.waitFor(() => expect(screen.getByText(/The connection was refused/)).toBeTruthy(), {
        timeout: 3000
      });
      view.unmount();

      await store.patchSettings({ proxy: { ...off, enabled: true, host: '10.8.0.1' } });
      const tried = vi.spyOn(api, 'testProxy');
      render(Settings);
      await fireEvent.click(screen.getByText('Test'));
      await vi.waitFor(() => expect(screen.getByText('Reachable in 23 ms.')).toBeTruthy(), {
        timeout: 3000
      });
      expect(tried).toHaveBeenCalledWith(expect.objectContaining({ host: '10.8.0.1', port: 1080 }));
      tried.mockRestore();
    });

    it('offers to use nothing but the proxy only where that can be done', async () => {
      await reset();
      await store.patchSettings({ proxy: { ...off, enabled: true, host: '10.8.0.1' } });
      const linux = render(Settings);
      const row = () => screen.getByText('Use nothing but the proxy').closest('.field')!;
      expect(row().textContent).toMatch(/DHT, local peer discovery, UPnP, incoming connections/);
      expect(row().textContent).toMatch(/Names are still looked up on\s+this machine/);
      await fireEvent.click(row().querySelector('input[role="switch"]')!);
      await vi.waitFor(() => expect(store.settings?.proxy.only).toBe(true));
      linux.unmount();

      store.proxyOnlySupported = false;
      render(Settings);
      expect(row().querySelector('input')).toBeNull();
      expect(row().textContent).toMatch(/Linux only/);
    });

    it('stops promising a port and an interface while nothing but the proxy is used', async () => {
      await reset();
      await store.patchSettings({
        bind_interface: 'wg0',
        proxy: { ...off, enabled: true, host: '10.8.0.1', only: true }
      });
      await store.restartEngine();
      expect(store.proxy).toEqual({ active: true, only: true });
      expect(store.engineStale).toBe(false);

      render(Settings);
      expect(screen.getByText('Not listening while nothing but the proxy is used.')).toBeTruthy();
      const tied = screen.getByText('Only use this network interface').closest('.field')!;
      expect(tied.textContent).toMatch(/nothing else to tie to an interface/);
      expect(screen.getByText('not listening')).toBeTruthy();

      await store.patchSettings({ bind_interface: '', proxy: off });
      await store.restartEngine();
      expect(store.proxy).toEqual({ active: false, only: false });
    });

    it('says beside both settings that the proxy is not tied to the interface', async () => {
      await reset();
      await store.patchSettings({
        bind_interface: 'wg0',
        proxy: { ...off, enabled: true, host: '10.8.0.1' }
      });
      render(Settings);
      const tied = screen.getByText('Only use this network interface').closest('.field')!;
      expect(tied.textContent).toMatch(/Connections through the proxy are not tied to it/);
      const proxied = screen.getByText('Use a SOCKS5 proxy').closest('.field')!;
      expect(proxied.textContent).toMatch(/Connections to the proxy are not tied to wg0/);
      await store.patchSettings({ bind_interface: '', proxy: off });
    });
  });

  describe('speed limits', () => {
    const field = (label: string) => screen.getByLabelText<HTMLInputElement>(label);
    const day = (name: string) => screen.getByRole('button', { name });

    it('takes a second pair of limits, either of which may be left empty', async () => {
      render(Settings);
      const down = field('Slow download limit in kilobytes per second');
      const up = field('Slow upload limit in kilobytes per second');
      expect([down.value, up.value]).toEqual(['1024', '256']);

      await fireEvent.change(down, { target: { value: '' } });
      await vi.waitFor(() => expect(store.settings?.slow_download_limit_kbps).toBe(0));
      await fireEvent.change(up, { target: { value: '128' } });
      await vi.waitFor(() => expect(store.settings?.slow_upload_limit_kbps).toBe(128));
      expect(store.settings?.upload_limit_kbps).toBe(4096);

      await store.patchSettings({ slow_download_limit_kbps: 1024, slow_upload_limit_kbps: 256 });
    });

    it('switches the slow limits and says they are in force', async () => {
      render(Settings);
      const row = screen.getByText('Slow limits').closest('.field')!;
      expect(row.textContent).toMatch(/A second pair of limits/);
      expect(row.textContent).toMatch(/the top bar, the tray menu and with Ctrl L/);

      await fireEvent.click(screen.getByRole('switch', { name: 'Slow limits' }));
      await vi.waitFor(() => expect(store.limits.slow).toBe(true));
      await vi.waitFor(() => expect(row.textContent).toMatch(/In force now\./));

      await fireEvent.click(screen.getByRole('switch', { name: 'Slow limits' }));
      await vi.waitFor(() => expect(store.limits.slow).toBe(false));
    });

    it('takes the days and the times of a schedule', async () => {
      render(Settings);
      const clockSwitch = () =>
        screen.getByRole('switch', { name: 'Switch to the slow limits by the clock' });
      expect(screen.queryByLabelText('Slow limits start at')).toBeNull();

      await fireEvent.click(clockSwitch());
      await vi.waitFor(() => expect(store.settings?.speed_schedule.enabled).toBe(true));
      const row = screen.getByText('Switch to the slow limits by the clock').closest('.field')!;
      const [nine, five] = [clock(9 * 60), clock(17 * 60)];
      await vi.waitFor(() =>
        expect(row.textContent).toContain(`Monday to Friday, from ${nine} until ${five}.`)
      );
      expect(field('Slow limits start at').value).toBe('09:00');
      expect(field('Slow limits end at').value).toBe('17:00');
      expect(day('Monday').getAttribute('aria-pressed')).toBe('true');
      expect(day('Saturday').getAttribute('aria-pressed')).toBe('false');

      await fireEvent.click(day('Saturday'));
      await vi.waitFor(() => expect(store.settings?.speed_schedule.days).toEqual([1, 2, 3, 4, 5, 6]));
      await fireEvent.click(day('Monday'));
      await vi.waitFor(() => expect(store.settings?.speed_schedule.days).toEqual([2, 3, 4, 5, 6]));
      expect(day('Monday').getAttribute('aria-pressed')).toBe('false');

      // An end before the start is the next day's.
      await fireEvent.change(field('Slow limits start at'), { target: { value: '22:00' } });
      await fireEvent.change(field('Slow limits end at'), { target: { value: '07:00' } });
      await vi.waitFor(() =>
        expect(store.settings?.speed_schedule).toMatchObject({ from: 22 * 60, to: 7 * 60 })
      );
      await vi.waitFor(() =>
        expect(row.textContent).toContain(
          `Tuesday to Saturday, from ${clock(22 * 60)} until ${clock(7 * 60)} the next day.`
        )
      );

      // A field that was emptied goes back to the time it had.
      const end = field('Slow limits end at');
      await fireEvent.change(end, { target: { value: '' } });
      expect(end.value).toBe('07:00');
      expect(store.settings?.speed_schedule.to).toBe(7 * 60);

      await store.patchSettings({ speed_schedule: { ...store.settings!.speed_schedule, days: [] } });
      await vi.waitFor(() => expect(row.textContent).toContain('Pick at least one day.'));

      await store.patchSettings({
        speed_schedule: { enabled: false, days: [1, 2, 3, 4, 5], from: 9 * 60, to: 17 * 60 }
      });
      await store.setSlowLimits(false);
    });
  });
});
