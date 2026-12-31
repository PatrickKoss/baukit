import { afterEach, beforeEach, describe, expect, it } from 'vitest';

import {
  expectScreen,
  expectStarted,
  note,
  openFrame,
  press,
  writeNote,
  type AppFrame,
} from './test-support/frame.js';

let app: AppFrame;

const textOf = (testId: string) =>
  [...app.window.document.querySelectorAll(`[data-testid="${testId}"]`)].map(
    ({ textContent }) => textContent,
  );

async function act(control: string, name: string, path: string): Promise<void> {
  press(app, control);
  await expectScreen(app, name, path);
}

async function browserBack(name: string, path: string): Promise<void> {
  app.window.history.back();
  await expectScreen(app, name, path);
}

/** Every screen in the page, also a hidden one, belongs to bob and is empty. */
function expectOnlyBob(): void {
  expect(new Set(textOf('account'))).toEqual(new Set(['bob']));
  expect(note(app)).toBe('');
}

beforeEach(async () => {
  app = await openFrame('/library');
  await expectStarted(app, 'Library', '/library');
  writeNote(app, 'of ada');
  await act('Open /library/7', 'Item 7', '/library/7');
  writeNote(app, 'of ada');
  await act('Open plans of the account', 'Plans qada', '/plans');
  await act('Sign out', 'Sign in', '/sign-in');
});

afterEach(() => {
  window.sessionStorage.removeItem('account');
  app.element.remove();
});

describe('browser Back to an address of the account before', () => {
  it('opens it for the next account that signed in without a page load', async () => {
    await act('Sign in as bob', 'Today', '/');
    expectOnlyBob();
    await browserBack('Item 7', '/library/7');
    expectOnlyBob();
    await browserBack('Library', '/library');
    expectOnlyBob();
  });

  it('opens it for the next account that signed in with a page load', async () => {
    window.sessionStorage.setItem('account', 'bob');
    app.window.location.replace('/');
    await expectStarted(app, 'Today', '/');
    app.window.history.back();
    await expectStarted(app, 'Item 7', '/library/7');
    expectOnlyBob();
    await browserBack('Library', '/library');
    expectOnlyBob();
  });

  it('shows none of its screens while nobody is signed in', async () => {
    await browserBack('Sign in', '/sign-in');
    expect(textOf('account')).toEqual([]);
  });
});
