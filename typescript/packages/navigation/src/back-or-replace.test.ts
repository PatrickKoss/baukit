import { describe, expect, it, vi } from 'vitest';

import { backOrReplace, browserNavigation } from './index.js';

type Route = '/workspace/items' | '/settings';

function navigation(canGoBack?: boolean) {
  return {
    ...(canGoBack === undefined ? {} : { canGoBack: () => canGoBack }),
    back: vi.fn<() => void>(),
    replace: vi.fn<(route: Route) => void>(),
  };
}

describe('backOrReplace', () => {
  it('uses available history', () => {
    const history = navigation(true);
    backOrReplace(history, '/workspace/items');

    expect(history.back).toHaveBeenCalledOnce();
    expect(history.replace).not.toHaveBeenCalled();
  });

  it.each([false, undefined])('replaces the route when canGoBack is %s', (canGoBack) => {
    const directLoad = navigation(canGoBack);
    backOrReplace(directLoad, '/workspace/items');

    expect(directLoad.back).not.toHaveBeenCalled();
    expect(directLoad.replace).toHaveBeenCalledWith('/workspace/items');
  });

  it.each([
    { length: 1, back: 0, replaced: 1 },
    { length: 2, back: 1, replaced: 0 },
  ])('reads a browser history of length $length', ({ length, back, replaced }) => {
    const browser = { history: { length, back: vi.fn() }, location: { replace: vi.fn() } };
    backOrReplace(browserNavigation(browser as unknown as Window), '/');

    expect(browser.history.back).toHaveBeenCalledTimes(back);
    expect(browser.location.replace).toHaveBeenCalledTimes(replaced);
  });
});
