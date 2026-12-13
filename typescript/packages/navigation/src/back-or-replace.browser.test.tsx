import { afterEach, expect, it } from 'vitest';

import {
  expectScreen,
  expectStarted,
  loadOtherSite,
  openFrame,
  press,
  type AppFrame,
} from './test-support/frame.js';

let app: AppFrame;

const open = async (path: string) => {
  app = openFrame(`/react-router${path}`);
  await expectStarted(app, path, `/react-router${path}`);
};

const act = async (control: string, path: string) => {
  press(app, control);
  await expectScreen(app, path, `/react-router${path}`);
};

afterEach(() => {
  app.element.remove();
});

it('replaces a cold deep link with the fallback', async () => {
  await open('/detail');
  await act('Back', '/list');
  expect(app.window.navigation.entries()).toHaveLength(1);
});

it('goes back to a screen of the app while React Router writes its own history state', async () => {
  await open('/list');
  await act('Open /detail', '/detail');
  expect(app.window.history.state).toMatchObject({ idx: 1 });
  await act('Back', '/list');
  expect(app.window.navigation.canGoForward).toBe(true);
});

it('goes back after a reload', async () => {
  await open('/list');
  await act('Open /detail', '/detail');
  const before = app.window.document;
  app.window.location.reload();
  await expect.poll(() => app.window.document !== before).toBe(true);
  await expectScreen(app, '/detail', '/react-router/detail');
  await act('Back', '/list');
  expect(app.window.navigation.canGoForward).toBe(true);
});

it('does not return to the other site that linked here', async () => {
  app = openFrame('/react-router/list');
  await loadOtherSite(app);
  app.element.src = '/react-router/detail';
  await expectScreen(app, '/detail', '/react-router/detail');
  expect(app.window.history.length).toBeGreaterThan(1);
  await act('Back', '/list');
});

it('does not count a forward entry', async () => {
  await open('/detail');
  await act('Open /list', '/list');
  app.window.history.back();
  await expectScreen(app, '/detail', '/react-router/detail');
  expect(app.window.history.length).toBeGreaterThan(1);
  await act('Back', '/list');
});
