import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { failOnUnexpectedConsole } from './testing.js';

const { error, warn } = console;
let check: () => void;

beforeEach(() => {
  const setCheck = (hook: () => void): void => {
    check = hook;
  };
  failOnUnexpectedConsole({ afterEach: setCheck, afterAll: () => undefined }, [/^\[known\]/u]);
});

afterEach(() => {
  console.error = error;
  console.warn = warn;
});

describe('failOnUnexpectedConsole', () => {
  it.each(['error', 'warn'] as const)('fails a test that calls console.%s, once', (method) => {
    console[method]('broken', new Error('cause'));

    expect(check).toThrow(`console.${method}: broken Error: cause`);
    expect(check).not.toThrow();
  });

  it('accepts listed messages', () => {
    console.warn('[known] deprecated');

    expect(check).not.toThrow();
  });

  it('accepts output a test takes over with a spy', () => {
    const spy = vi.spyOn(console, 'error').mockImplementation(() => undefined);
    console.error('expected');
    spy.mockRestore();

    expect(check).not.toThrow();
  });
});
