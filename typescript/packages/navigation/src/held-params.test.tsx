import { act, cleanup, render, screen } from '@testing-library/react';
import { StrictMode, type ReactElement } from 'react';
import { afterEach, expect, it } from 'vitest';

import { dropHeldParams, holdParams, useHeldParams, type HeldPage } from './index.js';

const PATTERN = '/invite/[token]';

function invitation(token: string): HeldPage {
  return { pattern: PATTERN, route: `/invite/${token}`, opensAt: '/invite', params: { token } };
}

function Invitation(): ReactElement {
  const held = useHeldParams(PATTERN);
  return <p>{held?.['token'] ?? 'open your link again'}</p>;
}

function open(): void {
  render(<Invitation />, { wrapper: StrictMode });
}

afterEach(() => {
  cleanup();
  dropHeldParams();
});

it('gives the secret to one screen, which keeps it while it is mounted', () => {
  holdParams(invitation('one-time'));
  open();
  expect(screen.getByText('one-time')).toBeDefined();
  cleanup();
  open();
  expect(screen.getByText('open your link again')).toBeDefined();
});

it('gives nothing to the screen of another route', () => {
  holdParams({ ...invitation('one-time'), pattern: '/reset/[code]' });
  open();
  expect(screen.getByText('open your link again')).toBeDefined();
});

it('shows the secret of a link that arrives while the screen is open', () => {
  open();
  act(() => {
    holdParams(invitation('second'));
  });
  expect(screen.getByText('second')).toBeDefined();
});

it('takes the secret from an open screen when the account ends', () => {
  holdParams(invitation('one-time'));
  open();
  act(dropHeldParams);
  expect(screen.getByText('open your link again')).toBeDefined();
});
