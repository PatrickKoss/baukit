// @vitest-environment jsdom
import type { PropsWithChildren } from 'react';
import { ApiUnavailableError, type ApiRequestInit } from '@baukit/api-runtime';
import { QueryClientProvider, queryOptions, useQuery } from '@tanstack/react-query';
import { act, renderHook, waitFor } from '@testing-library/react';
import { expect, it } from 'vitest';

import { usePressedLoad } from './pressed-load';
import { createAppQueryClient } from './query-client';

const sent: string[] = [];

/** Answers like the API client while network failures hold the API. */
function loadWhileHeld({ passNetworkHold }: ApiRequestInit): Promise<string> {
  if (passNetworkHold !== true) return Promise.reject(new ApiUnavailableError('request', 0));
  sent.push('request');
  return Promise.resolve('items');
}

it('sends a request for a press while the API is held, and for nothing else', async () => {
  const client = createAppQueryClient();
  const wrapper = ({ children }: PropsWithChildren) => (
    <QueryClientProvider client={client}>{children}</QueryClientProvider>
  );
  const { result } = renderHook(
    () => {
      const { queryFn, press } = usePressedLoad(loadWhileHeld);
      return { items: useQuery(queryOptions({ queryKey: ['items'], queryFn })), press };
    },
    { wrapper },
  );
  await waitFor(() => {
    expect(result.current.items.isError).toBe(true);
  });
  expect(sent).toEqual([]);

  await act(() => result.current.press(result.current.items.refetch));
  await waitFor(() => {
    expect(result.current.items.data).toBe('items');
  });
  await act(() => client.invalidateQueries());

  await waitFor(() => {
    expect(result.current.items.isError).toBe(true);
  });
  expect(sent).toHaveLength(1);
});
