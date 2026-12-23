import { act, renderHook } from '@testing-library/react-native';

function navigationOn(name: string) {
  const navigator = { stale: false, index: 0, routes: [{ key: name }] };
  return { index: 0, routes: [{ state: navigator }] };
}

const mockListeners = new Set<() => void>();
let mockPathname = '/delete-profile';
let mockState = navigationOn('(auth)');
const mockRouter = { replace: jest.fn() };
const mockContainer = {
  addListener: (_event: string, listener: () => void) => {
    mockListeners.add(listener);
    return () => {
      mockListeners.delete(listener);
    };
  },
  current: { getRootState: () => mockState },
};
jest.mock('expo-router', () => ({
  useRouter: () => mockRouter,
  usePathname: () => mockPathname,
  useSegments: () => ['(tabs)'],
  useGlobalSearchParams: () => ({}),
  useNavigationContainerRef: () => mockContainer,
}));

import { useSignInReturn } from './sign-in-return';

function announceRoute() {
  return act(() => {
    for (const listener of mockListeners) listener();
  });
}

it('opens the opened route when the session comes before the path has changed', async () => {
  const app = await renderHook(
    ({ signedIn }: { readonly signedIn: boolean }) => {
      useSignInReturn(signedIn, signedIn);
    },
    { initialProps: { signedIn: false } },
  );
  await announceRoute();
  mockState = navigationOn('(tabs)');
  await app.rerender({ signedIn: true });
  expect(mockRouter.replace).not.toHaveBeenCalled();
  mockPathname = '/';
  await announceRoute();
  expect(mockRouter.replace.mock.calls).toEqual([['/delete-profile']]);
});
