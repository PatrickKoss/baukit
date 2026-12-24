import { describe, expect, it } from 'vitest';

import { expectNoToken } from './session';
import { tokenPlaces, type StoredEntry } from './stored-tokens';

const jwt = ['header', 'payload', 'signature']
  .map((part) => Buffer.from(JSON.stringify({ part })).toString('base64url'))
  .join('.');
const opaque = ['made', 'up', 'opaque'].join('~');

function failureOf(entries: readonly StoredEntry[], tokens: readonly string[]): string {
  try {
    expectNoToken(entries, tokens);
  } catch (error) {
    return error instanceof Error ? `${error.message}\n${error.stack ?? ''}` : String(error);
  }
  throw new Error('the check accepted the entries');
}

describe('tokenPlaces', () => {
  it('finds nothing in storage without a token', () => {
    const entries: StoredEntry[] = [
      { place: ['localStorage', 'account'], text: 'user-1' },
      { place: ['indexedDB', 'app', 'items'], text: '' },
    ];
    expect(tokenPlaces(entries, [opaque])).toEqual([]);
  });

  it('names the key of a value that holds a JWT', () => {
    const entries: StoredEntry[] = [
      { place: ['localStorage', 'theme'], text: 'dark' },
      { place: ['localStorage', 'session'], text: `{"access":"${jwt}"}` },
    ];
    expect(tokenPlaces(entries, [])).toEqual(['localStorage > session']);
  });

  it('finds an issued token that is no JWT', () => {
    const entries: StoredEntry[] = [
      { place: ['indexedDB', 'app', 'sessions', '1'], text: `Bearer ${opaque}` },
    ];
    expect(tokenPlaces(entries, [])).toEqual([]);
    expect(tokenPlaces(entries, [opaque])).toEqual(['indexedDB > app > sessions > 1']);
  });

  it.each([jwt, opaque])('replaces a name that holds a token', (token) => {
    const entries: StoredEntry[] = [
      { place: ['sessionStorage', `session:${token}`], text: 'open' },
      { place: ['indexedDB', 'app', 'sessions', token], text: '' },
    ];
    expect(tokenPlaces(entries, [opaque])).toEqual([
      'sessionStorage > (name holds a token)',
      'indexedDB > app > sessions > (name holds a token)',
    ]);
  });

  it('reports a database named after a token once, not for each record', () => {
    const entries: StoredEntry[] = [
      { place: ['indexedDB', jwt], text: '' },
      { place: ['indexedDB', jwt, 'items'], text: '' },
      { place: ['indexedDB', jwt, 'items', '1'], text: 'milk' },
    ];
    expect(tokenPlaces(entries, [])).toEqual(['indexedDB > (name holds a token)']);
  });
});

describe('expectNoToken', () => {
  it('accepts storage without a token', () => {
    expect(() => {
      expectNoToken([{ place: ['localStorage', 'account'], text: 'user-1' }], [opaque]);
    }).not.toThrow();
  });

  it('fails with the places and without a stored value or a token', () => {
    const failure = failureOf(
      [
        { place: ['localStorage', 'session'], text: `private-value ${jwt}` },
        { place: ['indexedDB', 'app', 'sessions', opaque], text: 'private-value' },
      ],
      [opaque],
    );
    expect(failure).toContain('localStorage > session');
    expect(failure).toContain('indexedDB > app > sessions > (name holds a token)');
    for (const hidden of [jwt, opaque, 'private-value']) {
      expect(failure.includes(hidden)).toBe(false);
    }
  });
});
