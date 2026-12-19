/// <reference types="vite/client" />
import { describe, expect, it } from 'vitest';

const sheets = import.meta.glob<string>(['../**/*.svelte', '../**/*.css'], {
  query: '?raw',
  import: 'default',
  eager: true
});

describe('styles', () => {
  // WebKitGTK reads only the prefixed property, and Chromium shows no sign of one missing.
  it('writes every user-select with its -webkit- twin', () => {
    const unpaired = Object.entries(sheets).filter(([, css]) => {
      const plain = [...css.matchAll(/(?<!-)user-select: (\w+)/g)].map((m) => m[1]);
      const prefixed = [...css.matchAll(/-webkit-user-select: (\w+)/g)].map((m) => m[1]);
      return plain.join() !== prefixed.join();
    });
    expect(Object.keys(sheets).length).toBeGreaterThan(20);
    expect(unpaired.map(([name]) => name)).toEqual([]);
  });
});
