import { fireEvent, render, screen } from '@testing-library/svelte';
import { describe, expect, it } from 'vitest';
import ContextMenu, { type MenuItem } from './ContextMenu.svelte';

describe('ContextMenu', () => {
  it('opens an item\'s choices in place and closes once one is picked', async () => {
    const ran: string[] = [];
    let closed = 0;
    const items: (MenuItem | 'separator')[] = [
      { label: 'Pause', run: () => ran.push('pause') },
      {
        label: 'Label',
        items: [
          { label: 'No label', checked: false, run: () => ran.push('none') },
          { label: 'Films', checked: true, run: () => ran.push('films') }
        ]
      }
    ];
    render(ContextMenu, { x: 10, y: 10, items, onclose: () => (closed += 1) });

    await fireEvent.click(screen.getByRole('menuitem', { name: 'Label' }));
    expect(closed).toBe(0);
    expect(screen.queryByRole('menuitem', { name: 'Pause' })).toBeNull();
    const films = screen.getByRole('menuitemradio', { name: 'Films' });
    expect(films.getAttribute('aria-checked')).toBe('true');
    expect(screen.getByRole('menuitemradio', { name: 'No label' }).getAttribute('aria-checked')).toBe(
      'false'
    );

    // The left arrow goes back to the menu the choices came from.
    await fireEvent.keyDown(window, { key: 'ArrowLeft' });
    expect(screen.queryByRole('menuitem', { name: 'Pause' })).not.toBeNull();

    await fireEvent.click(screen.getByRole('menuitem', { name: 'Label' }));
    await fireEvent.click(screen.getByRole('menuitemradio', { name: 'No label' }));
    expect(ran).toEqual(['none']);
    expect(closed).toBe(1);
  });
});
