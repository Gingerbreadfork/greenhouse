import { describe, expect, it } from 'vitest';
import { EDGE, dragMode, dragSelection, edgeSpeed, rowsCovered } from './dragselect';

const keys = (held: Partial<{ shiftKey: boolean; ctrlKey: boolean; metaKey: boolean }>) => ({
  shiftKey: false,
  ctrlKey: false,
  metaKey: false,
  ...held
});

describe('dragMode', () => {
  it('replaces by default, adds with Shift and flips with Ctrl', () => {
    expect(dragMode(keys({}))).toBe('replace');
    expect(dragMode(keys({ shiftKey: true }))).toBe('add');
    expect(dragMode(keys({ ctrlKey: true }))).toBe('toggle');
    expect(dragMode(keys({ metaKey: true, shiftKey: true }))).toBe('toggle');
  });
});

describe('rowsCovered', () => {
  // Ten rows of 50, the first starting 100 down.
  const rows = (from: number, to: number) => rowsCovered(from, to, 100, 50, 10);

  it('takes every row the drag touches, whichever way it ran', () => {
    expect(rows(110, 260)).toEqual([0, 3]);
    expect(rows(260, 110)).toEqual([0, 3]);
    expect(rows(160, 170)).toEqual([1, 1]);
  });

  it('stops at the first and last row', () => {
    expect(rows(20, 130)).toEqual([0, 0]);
    expect(rows(540, 900)).toEqual([8, 9]);
    expect(rows(0, 2000)).toEqual([0, 9]);
  });

  it('covers nothing above the first row or below the last', () => {
    expect(rows(10, 90)).toBeNull();
    expect(rows(620, 800)).toBeNull();
    expect(rowsCovered(0, 100, 0, 50, 0)).toBeNull();
    expect(rowsCovered(0, 100, 0, 0, 5)).toBeNull();
  });
});

describe('dragSelection', () => {
  it('replaces the selection on a plain drag', () => {
    expect(dragSelection([1, 2], [3, 4], 'replace')).toEqual([3, 4]);
    expect(dragSelection([1, 2], [], 'replace')).toEqual([]);
  });

  it('adds to it with Shift, without repeating a row', () => {
    expect(dragSelection([1, 2], [2, 3], 'add')).toEqual([1, 2, 3]);
  });

  it('flips the rows covered with Ctrl', () => {
    expect(dragSelection([1, 2], [2, 3], 'toggle')).toEqual([1, 3]);
    expect(dragSelection([1, 2], [], 'toggle')).toEqual([1, 2]);
  });
});

describe('edgeSpeed', () => {
  it('stays still away from the edges', () => {
    expect(edgeSpeed(200, 400)).toBe(0);
    expect(edgeSpeed(EDGE, 400)).toBe(0);
    expect(edgeSpeed(400 - EDGE, 400)).toBe(0);
  });

  it('scrolls up near the top and down near the bottom', () => {
    expect(edgeSpeed(5, 400)).toBeLessThan(0);
    expect(edgeSpeed(395, 400)).toBeGreaterThan(0);
  });

  it('speeds up past the edge, up to a limit', () => {
    expect(edgeSpeed(460, 400)).toBeGreaterThan(edgeSpeed(390, 400));
    expect(edgeSpeed(-60, 400)).toBeLessThan(edgeSpeed(10, 400));
    expect(edgeSpeed(5000, 400)).toBe(1800);
    expect(edgeSpeed(-5000, 400)).toBe(-1800);
  });
});
