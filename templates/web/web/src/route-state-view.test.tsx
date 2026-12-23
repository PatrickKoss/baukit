// @vitest-environment jsdom

import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { deriveDetailRouteState } from '@baukit/navigation';
import type { ReactElement } from 'react';
import { afterEach, beforeEach, expect, it } from 'vitest';

import { useLocationSearch } from './app-hooks';
import { NavigationShell } from './navigation-shell';
import { DetailRouteStateView } from './route-state-view';

function App(): ReactElement {
  const [search, refreshSearch] = useLocationSearch();
  const id = new URLSearchParams(search).get('item') ?? '';
  return (
    <>
      <NavigationShell onLocationChange={refreshSearch} />
      <DetailRouteStateView
        record={id}
        state={deriveDetailRouteState({
          id,
          isValidId: () => true,
          loading: false,
          error: null,
          value: id,
        })}
        onExit={() => undefined}
        renderReady={(item) => (
          <>
            <h1>{`Item ${item}`}</h1>
            <input aria-label="Note" />
          </>
        )}
      />
    </>
  );
}

const draft = () => screen.getByLabelText<HTMLInputElement>('Note').value;

function open(address: string): void {
  act(() => {
    window.history.pushState(null, '', address);
    window.dispatchEvent(new PopStateEvent('popstate'));
  });
}

beforeEach(() => {
  window.history.replaceState(null, '', '/?item=1');
  render(<App />);
  fireEvent.change(screen.getByLabelText('Note'), { target: { value: 'typed for one' } });
  expect(draft()).toBe('typed for one');
});
afterEach(cleanup);

it('drops the draft when the address opens another item', () => {
  open('/?item=2');
  expect(screen.getByRole('heading').textContent).toBe('Item 2');
  expect(draft()).toBe('');
});

it('keeps the draft when another part of the address changes', () => {
  open('/?item=1&sort=name');
  expect(draft()).toBe('typed for one');
});
