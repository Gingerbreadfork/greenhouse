import { fireEvent, render, screen } from '@testing-library/svelte';
import { afterEach, beforeAll, describe, expect, it, vi } from 'vitest';
import TopBar from './TopBar.svelte';
import { api } from '../api';
import { clock } from '../limits';
import { store } from '../store.svelte';

beforeAll(() => store.init());

const show = () => render(TopBar, { onadd() {}, onpick() {} });
const button = () => screen.getByRole('button', { name: /^Slow limits/ });

describe('the slow limits switch in the top bar', () => {
  afterEach(async () => {
    vi.useRealTimers();
    await store.patchSettings({ speed_schedule: { ...store.settings!.speed_schedule, enabled: false } });
    await store.setSlowLimits(false);
  });

  it('switches the slow limits on and off, and shows which it is', async () => {
    show();
    const set = vi.spyOn(api, 'setSlowLimits');
    expect(button().getAttribute('aria-pressed')).toBe('false');
    expect(button().textContent?.trim()).toBe('');
    expect(button().title).toBe(
      'Switch to the slow limits: 1.0 MB/s down, 256 KB/s up. Ctrl L'
    );

    await fireEvent.click(button());
    await vi.waitFor(() => expect(button().getAttribute('aria-pressed')).toBe('true'));
    expect(set).toHaveBeenLastCalledWith(true);
    expect(button().textContent?.trim()).toBe('Slow');
    expect(button().title).toBe(
      'Slow limits are on: 1.0 MB/s down, 256 KB/s up. Ctrl L switches back.'
    );

    await fireEvent.click(button());
    await vi.waitFor(() => expect(button().getAttribute('aria-pressed')).toBe('false'));
    expect(set).toHaveBeenLastCalledWith(false);
    set.mockRestore();
  });

  it('says when a schedule will next switch them', async () => {
    // A Monday morning, inside a window that runs from nine to five.
    vi.useFakeTimers({ toFake: ['Date'] });
    vi.setSystemTime(new Date(2026, 2, 9, 10, 0));
    show();
    await store.patchSettings({
      speed_schedule: { enabled: true, days: [1, 2, 3, 4, 5], from: 9 * 60, to: 17 * 60 }
    });

    const five = clock(17 * 60);
    await vi.waitFor(() => expect(button().getAttribute('aria-pressed')).toBe('true'));
    expect(button().textContent?.replace(/\s+/g, ' ').trim()).toBe(`Slow until ${five}`);
    expect(button().getAttribute('aria-label')).toBe(`Slow limits, on until ${five}`);

    // Switched off by hand, it is next due when tomorrow's window starts.
    await fireEvent.click(button());
    await vi.waitFor(() => expect(button().getAttribute('aria-pressed')).toBe('false'));
    expect(button().title).toContain(`They come on by themselves from ${clock(9 * 60)}.`);
    expect(store.limits.next).toEqual({ weekday: 2, minute: 9 * 60, within_a_day: true });
  });
});
