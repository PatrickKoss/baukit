// @vitest-environment jsdom
import { PostHog, type CaptureResult } from 'posthog-js';
import type { AnalyticsContext } from '@baukit/analytics-core';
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
const captured_at = '2026-08-08T10:00:00.000Z';

/** Sends an identify and one event from the open page, and returns what leaves the SDK. */
async function eventsOf(options: PostHogWebInitOptions = {}): Promise<readonly CaptureResult[]> {
  const events: CaptureResult[] = [];
  const instance = new PostHog();
  const transport = createPostHogWebTransport({
    apiKey: 'phc_address',
    apiHost: 'https://posthog.example.test',
    options: { ...options, persistence: 'memory' },
    initializer: (key, config) => {
      instance.init(key, config);
      instance.on('eventCaptured', (event: CaptureResult) => events.push(event));
      return instance;
    },
  });
  await transport.send([
    { type: 'identify', captured_at, anonymous_id: 'anonymous', user_id: USER_ID, traits: {} },
    {
      type: 'capture',
      captured_at,
      anonymous_id: 'anonymous',
      user_id: USER_ID,
      event: { ...context, name: 'invitation_opened', properties: { source: 'mail' } },
    },
  ]);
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
