import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { catchUpMarker } from './catchup';

describe('catchUpMarker', () => {
  let frames: FrameRequestCallback[] = [];
  let root: HTMLElement;

  /** Draws one frame, running the callbacks that were waiting for it. */
  const frame = () => {
    const due = frames;
    frames = [];
    for (const callback of due) callback(0);
  };

  beforeEach(() => {
    frames = [];
    root = document.createElement('div');
    vi.stubGlobal('requestAnimationFrame', (callback: FrameRequestCallback) =>
      frames.push(callback)
    );
  });

  afterEach(() => vi.unstubAllGlobals());

  it('leaves steady ticks to animate', () => {
    const tick = catchUpMarker(root);
    for (const now of [0, 900, 1800]) {
      tick(now);
      expect(root.dataset.catchup).toBeUndefined();
      frame();
      frame();
    }
  });

  it('marks a tick that comes after a long wait, for one drawn frame', () => {
    const tick = catchUpMarker(root);
    tick(0);
    frame();
    frame();

    tick(60_000);
    expect(root.dataset.catchup).toBe('');
    frame();
    expect(root.dataset.catchup).toBe('');
    frame();
    expect(root.dataset.catchup).toBeUndefined();

    tick(60_900);
    expect(root.dataset.catchup).toBeUndefined();
  });

  it('marks ticks that arrive while no frames are drawn', () => {
    const tick = catchUpMarker(root);
    tick(0);
    tick(900);
    expect(root.dataset.catchup).toBe('');
    tick(1800);

    // The window is drawn again: the first frame still carries the mark.
    frame();
    expect(root.dataset.catchup).toBe('');
    frame();
    expect(root.dataset.catchup).toBeUndefined();

    tick(2700);
    expect(root.dataset.catchup).toBeUndefined();
  });
});
