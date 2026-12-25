// @vitest-environment jsdom
import { describe, expect, it, vi } from 'vitest';

import { hasDocument, isReactNative } from './platform.js';

describe('hasDocument', () => {
  it('is true in a document environment', () => {
    expect(hasDocument()).toBe(true);
  });

  it('is false where React Native runs, which has no document', () => {
    vi.stubGlobal('document', undefined);
    try {
      expect(hasDocument()).toBe(false);
    } finally {
      vi.unstubAllGlobals();
    }
  });
});

describe('isReactNative', () => {
  it.each([
    ['in a browser or on a server', {}, false],
    ['without a navigator', undefined, false],
    ['where React Native set the product', { product: 'ReactNative' }, true],
  ])('is right %s', (_place, navigator, expected) => {
    vi.stubGlobal('navigator', navigator);
    try {
      expect(isReactNative()).toBe(expected);
    } finally {
      vi.unstubAllGlobals();
    }
  });
});
