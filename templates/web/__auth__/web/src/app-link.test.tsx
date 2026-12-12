// @vitest-environment jsdom

import { cleanup, createEvent, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';

import { AppLink } from './app-link';

beforeEach(() => {
  window.history.replaceState(null, '', '/');
});
afterEach(cleanup);

it('changes the address and tells the app, without a page load', () => {
  const routeChanged = vi.fn();
  window.addEventListener('popstate', routeChanged, { once: true });
  render(<AppLink href="/?item=1">Open item</AppLink>);

  const link = screen.getByRole('link', { name: 'Open item' });
  const click = createEvent.click(link, { button: 0 });
  fireEvent(link, click);

  expect(click.defaultPrevented).toBe(true);
  expect(window.location.search).toBe('?item=1');
  expect(routeChanged).toHaveBeenCalledTimes(1);
});

it('leaves a click with a modifier key to the browser', () => {
  render(<AppLink href="/?item=1">Open item</AppLink>);
  const link = screen.getByRole('link', { name: 'Open item' });
  link.addEventListener('click', (event) => {
    expect(event.defaultPrevented).toBe(false);
  });
  fireEvent.click(link, { button: 0, ctrlKey: true });

  expect(window.location.search).toBe('');
});
