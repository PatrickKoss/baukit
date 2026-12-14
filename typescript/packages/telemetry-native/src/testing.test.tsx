// @vitest-environment jsdom
import { act, cleanup, render } from '@testing-library/react';
import { useEffect, useState } from 'react';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';

import { failOnUnexpectedConsole } from './testing.js';

const UPDATE_DELAY_MS = 5;
const { error, warn } = console;
let check: () => void;

function useLateUpdate(): null {
  const [, setUpdated] = useState(false);
  useEffect(() => {
    const timer = setTimeout(() => {
      setUpdated(true);
    }, UPDATE_DELAY_MS);
    return () => {
      clearTimeout(timer);
    };
  }, []);
  return null;
}

function VirtualizedList(): null {
  return useLateUpdate();
}

function OrderScreen(): null {
  return useLateUpdate();
}

async function renderPastTheUpdate(Component: () => null): Promise<void> {
  render(<Component />);
  await new Promise((resolve) => setTimeout(resolve, UPDATE_DELAY_MS * 4));
}

beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  failOnUnexpectedConsole(
    {
      afterEach: (hook) => {
        check = hook;
      },
      afterAll: () => undefined,
    },
    [/^\[known\]/u],
  );
});

afterEach(() => {
  act(cleanup);
  console.error = error;
  console.warn = warn;
  vi.unstubAllGlobals();
});

it('accepts the late update of a VirtualizedList', async () => {
  await renderPastTheUpdate(VirtualizedList);

  expect(check).not.toThrow();
});

it('fails on the late update of any other component', async () => {
  await renderPastTheUpdate(OrderScreen);

  expect(check).toThrow(/not wrapped in act[\s\S]* OrderScreen$/u);
});

it('accepts the messages a product lists and fails on others', () => {
  console.warn('[known] deprecated');
  expect(check).not.toThrow();

  console.error('broken VirtualizedList');
  expect(check).toThrow('console.error: broken VirtualizedList');
});
