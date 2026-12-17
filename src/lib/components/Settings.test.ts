import { fireEvent, render, screen } from '@testing-library/svelte';
import { tick } from 'svelte';
import { beforeAll, describe, expect, it, vi } from 'vitest';
import Settings from './Settings.svelte';
import { store } from '../store.svelte';
import { api } from '../api';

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
});
