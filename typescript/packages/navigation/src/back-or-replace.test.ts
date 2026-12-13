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
    {
      title: 'an entry of the app behind it',
      navigation: { canGoBack: true },
      back: 1,
      replaced: 0,
    },
    {
      title: 'no entry of the app behind it',
      navigation: { canGoBack: false },
      back: 0,
      replaced: 1,
    },
    { title: 'no Navigation API', navigation: undefined, back: 0, replaced: 1 },
  ])('reads a browser with $title', ({ navigation: api, back, replaced }) => {
    const browser = {
      navigation: api,
      history: { length: 5, back: vi.fn() },
      location: { replace: vi.fn() },
    };
    backOrReplace(browserNavigation(browser), '/');

    expect(browser.history.back).toHaveBeenCalledTimes(back);
    expect(browser.location.replace).toHaveBeenCalledTimes(replaced);
  });
});
