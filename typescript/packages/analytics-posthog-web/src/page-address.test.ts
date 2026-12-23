// @vitest-environment jsdom
import { PostHog, type CaptureResult } from 'posthog-js';
import type { AnalyticsContext, AnalyticsEnvelope } from '@baukit/analytics-core';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';

import { createPostHogWebTransport, type PostHogWebInitOptions } from './index.js';

const context: AnalyticsContext = {
  schema_version: 1,
  app: 'example-web',
  app_version: '1.0.0',
  platform: 'web',
  environment: 'test',
  locale: 'en-GB',
};
const USER_ID = '10000000-0000-4000-8000-000000000001';
const ANONYMOUS_ID = '20000000-0000-4000-8000-000000000002';
const captured_at = '2026-08-08T10:00:00.000Z';

function opened(user_id: string | undefined): AnalyticsEnvelope {
  return {
    type: 'capture',
    captured_at,
    anonymous_id: ANONYMOUS_ID,
    ...(user_id !== undefined && { user_id }),
    event: { ...context, name: 'invitation_opened', properties: { source: 'mail' } },
  };
}

const SIGN_IN: readonly AnalyticsEnvelope[] = [
  { type: 'identify', captured_at, anonymous_id: ANONYMOUS_ID, user_id: USER_ID, traits: {} },
  opened(USER_ID),
];

/** Sends the envelopes from the open page as after a page load, and returns what leaves the SDK. */
async function eventsOf(
  options: PostHogWebInitOptions = {},
  envelopes = SIGN_IN,
): Promise<readonly CaptureResult[]> {
  const events: CaptureResult[] = [];
  const instance = new PostHog();
  const transport = createPostHogWebTransport({
    apiKey: 'phc_address',
    apiHost: 'https://posthog.example.test',
    options,
    initializer: (key, config) => {
      instance.init(key, config);
      instance.on('eventCaptured', (event: CaptureResult) => events.push(event));
      return instance;
    },
  });
  await transport.send(envelopes);
  return events;
}

beforeEach(() => {
  vi.stubGlobal(
    'fetch',
    vi.fn(() => Promise.resolve(new Response('{}'))),
  );
  window.history.replaceState(null, '', '/invite/one-time-code?tab=a#top');
});

afterEach(() => {
  localStorage.clear();
  sessionStorage.clear();
  for (const cookie of document.cookie.split('; ')) {
    document.cookie = `${cookie.split('=', 1)[0] ?? ''}=; max-age=0; path=/`;
  }
  vi.unstubAllGlobals();
  window.history.replaceState(null, '', '/');
});

it('sends no address of the open page', async () => {
  const events = await eventsOf();
  expect(events.map(({ event }) => event)).toEqual(['$identify', 'invitation_opened']);
  expect(JSON.stringify(events)).not.toContain('one-time-code');
  expect(events[1]?.properties).toMatchObject({ source: 'mail', app: 'example-web' });
});

it('runs the before_send of the product first', async () => {
  const events = await eventsOf({
    before_send: (event) =>
      event && {
        ...event,
        properties: { ...event.properties, plan: 'team', $current_url: 'https://a.test/invite/x' },
      },
  });
  expect(events[1]?.properties).toMatchObject({ plan: 'team' });
  expect(events[1]?.properties).not.toHaveProperty('$current_url');
});

/** Everything that a page load leaves in the browser. */
function storedInBrowser(): string {
  return JSON.stringify([
    Object.entries(localStorage),
    Object.entries(sessionStorage),
    document.cookie,
  ]);
}

it('stores no address of the open page in the browser', async () => {
  await eventsOf();
  expect(storedInBrowser()).not.toContain('invite');
  expect(storedInBrowser()).not.toContain('one-time-code');
});

it('stores the first address when the app chooses the storage of the browser', async () => {
  await eventsOf({ persistence: 'localStorage' });
  expect(storedInBrowser()).toContain('one-time-code');
});

it.each([
  ['signed-in', USER_ID],
  ['anonymous', undefined],
])('keeps the ID of a %s person after a page load', async (_person, user_id) => {
  const visit = (): Promise<readonly CaptureResult[]> => eventsOf({}, [opened(user_id)]);
  const events = [...(await visit()), ...(await visit())];
  expect(events.map(({ properties }): unknown => properties['distinct_id'])).toEqual(
    Array(2).fill(user_id ?? ANONYMOUS_ID),
  );
});
