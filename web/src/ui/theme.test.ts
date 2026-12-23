import { describe, expect, it } from 'vitest';
import { resolveIsDark } from './theme';

describe('resolveIsDark', () => {
  it('zwraca true dla jawnego trybu dark', () => {
    expect(resolveIsDark('dark')).toBe(true);
  });

  it('zwraca false dla jawnego trybu light', () => {
    expect(resolveIsDark('light')).toBe(false);
  });

  it('nie rzuca wyjątku w środowisku bez window.matchMedia dla trybu system', () => {
    expect(resolveIsDark('system')).toBe(false);
  });
});
