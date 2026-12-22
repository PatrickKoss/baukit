import { act, screen } from '@testing-library/react-native';
import { router, Stack } from 'expo-router';

import { press, start } from './test-support/expo-native.js';
import { expoRoutes } from './test-support/expo-tree.js';

describe('fullTabHistory on native, after a cold start in a section with a stack', () => {
  it('leaves no second entry when the user returns to the first screen', async () => {
    await start('/library', 'Library');
    await press('Open /orders/gift', 'Gift');
    await press('Up', 'Library');
    expect(router.canGoBack()).toBe(false);
  });

  it('leaves no entry for a screen that the stack of the section still holds', async () => {
    await start('/library/7', 'Item 7');
    await press('Open /plans', 'Plans');
    await press('Replace with /library/8', 'Item 8');
    await press('Back', 'Item 7');
    await press('Back', 'Library');
    expect(router.canGoBack()).toBe(false);
  });

  it('returns to the first screen with its own parameters', async () => {
    await start('/library?filter=open', 'Library open');
    await press('Open /plans', 'Plans');
    await press('Replace with /library', 'Library');
    await press('Back', 'Library open');
    expect(router.canGoBack()).toBe(false);
  });

  it('returns to the first screen with its own parameters after a screen in between', async () => {
    await start('/library', 'Library');
    await press('Open /plans', 'Plans');
    await press('Open /', 'Today');
    await press('Replace with /library?filter=open', 'Library open');
    await press('Back', 'Plans');
    await press('Back', 'Library');
    expect(router.canGoBack()).toBe(false);
  });

  it('returns to the first screen with its own parameters after opening the section again', async () => {
    await start('/library?filter=open', 'Library open');
    await press('Open /plans', 'Plans');
    await press('Open /library', 'Library');
    await press('Back', 'Plans');
    await press('Back', 'Library open');
    expect(router.canGoBack()).toBe(false);
  });
});

describe('fullTabHistory on native, on a walk through several screens', () => {
  it('opens a section whose screen got a parameter of another type', async () => {
    await start('/library/files/a/b', 'Files a,b');
    await act(() => {
      router.setParams({ rest: 'x' });
    });
    expect(screen.getAllByRole('header').at(-1)).toHaveTextContent('Files x');
    await press('Open /plans', 'Plans');
    await press('Replace with /library', 'Library');
    await press('Back', 'Files x');
  });

  it('keeps the first section when two replaces led away from it', async () => {
    await start('/library/7', 'Item 7');
    await press('Open /plans', 'Plans');
    await press('Replace with /library/8', 'Item 8');
    await press('Replace with /', 'Today');
    await press('Back', 'Item 8');
    await press('Back', 'Item 7');
    await press('Back', 'Library');
    expect(router.canGoBack()).toBe(false);
  });

  it('keeps the first section when two buttons led up from it', async () => {
    await start('/library/7', 'Item 7');
    await press('Open /orders/gift', 'Gift');
    await press('Up', 'Library');
    await press('Up', 'Today');
    await press('Back', 'Library');
    await press('Back', 'Item 7');
    await press('Back', 'Library');
    expect(router.canGoBack()).toBe(false);
  });

  it('keeps the first screen when a replace led back to it and another one away', async () => {
    await start('/library', 'Library');
    await press('Open /orders/gift', 'Gift');
    await press('Up', 'Library');
    await press('Replace with /plans', 'Plans');
    await press('Back', 'Library');
    expect(router.canGoBack()).toBe(false);
  });

  it('keeps the first screen when a replace led back to it and its parameters changed', async () => {
    await start('/library', 'Library');
    await press('Open /orders/gift', 'Gift');
    await press('Up', 'Library');
    await press('Open /library?filter=open', 'Library open');
    await press('Back', 'Library');
    expect(router.canGoBack()).toBe(false);
  });

  it('has no Back to a screen that opened again in place', async () => {
    await start('/plans?q=1', 'Plans q1');
    await press('Open /', 'Today');
    await press('Replace with /plans', 'Plans');
    await press('Open /plans?q=1', 'Plans q1');
    expect(router.canGoBack()).toBe(false);
  });

  it('follows the identity that the app gives its screens', async () => {
    const identity = (name: string, params: Record<string, unknown>) =>
      `${name}/${String(params['id'])}/${String(params['q'])}`;
    const Library = () => (
      <Stack>
        <Stack.Screen name="[id]" dangerouslySingular={identity} />
      </Stack>
    );
    await start('/library/7?q=1', 'Item 7 q1', {
      ...expoRoutes,
      '(tabs)/library/_layout': {
        default: Library,
        unstable_settings: { initialRouteName: 'index' },
      },
    });
    await press('Open /plans', 'Plans');
    await press('Replace with /library/7', 'Item 7');
    await press('Back', 'Item 7 q1');
    await press('Back', 'Library');
    expect(router.canGoBack()).toBe(false);
  });
});
