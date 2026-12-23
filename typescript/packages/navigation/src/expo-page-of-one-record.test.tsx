import { render } from '@testing-library/react';
import { startTransition, useEffect, useLayoutEffect, useState, type ReactElement } from 'react';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';

import { pageOfOneRecord } from './expo-page-of-one-record.js';

const events: string[] = [];
const shown: string[] = [];
type Start = (update: () => void) => void;

function Page({ id }: { readonly id: string }): ReactElement {
  useLayoutEffect(() => {
    events.push(`${id} sets its title`);
  }, [id]);
  useEffect(
    () => () => {
      events.push(`${id} clears its title`);
    },
    [id],
  );
  return <h1>{`Item ${id}`}</h1>;
}

function App({ start }: { readonly start: Start }): ReactElement {
  const [id, setId] = useState('1');
  return (
    <>
      <button
        onClick={() => {
          start(() => {
            setId('2');
          });
        }}
      />
      <main>
        {pageOfOneRecord({
          route: { name: 'items/[id]', params: { id } },
          children: <Page id={id} />,
        })}
      </main>
    </>
  );
}

beforeEach(() => {
  events.length = 0;
  shown.length = 0;
});

afterEach(() => {
  vi.unstubAllGlobals();
});

it.each([
  [
    'at once',
    (update: () => void) => {
      update();
    },
  ],
  ['in a transition', startTransition],
])(
  'opens the next record %s without an empty frame, after the last one has closed',
  async (_how, start) => {
    const { container } = render(<App start={start} />);
    const page = container.querySelector('main');
    if (page === null) throw new Error('No page.');
    new MutationObserver(() => shown.push(page.textContent)).observe(page, {
      childList: true,
      subtree: true,
    });
    vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', false);
    container.querySelector('button')?.click();
    await vi.waitFor(() => {
      expect(page.textContent).toBe('Item 2');
    });
    await vi.waitFor(() => {
      expect(shown.length).toBeGreaterThan(0);
    });
    expect(shown.filter((text) => text !== 'Item 2')).toEqual([]);
    expect(events).toEqual(['1 sets its title', '1 clears its title', '2 sets its title']);
  },
);
