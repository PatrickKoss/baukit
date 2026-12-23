// @vitest-environment node
import type { UserConfigExport } from 'vite';
import { describe, expect, it } from 'vitest';

import exploreConfig, { withApiStubs } from './vite.config.ts';

const PREVIEW = { command: 'serve', mode: 'production', isPreview: true } as const;
const APP = { base: '/shop/', plugins: [{ name: 'app' }] };

describe('withApiStubs', () => {
  it.each<[string, UserConfigExport]>([
    ['an object', APP],
    ['a promise', Promise.resolve(APP)],
    ['a function', () => APP],
    ['an async function', () => Promise.resolve(APP)],
  ])('keeps the config of the app when it is %s', async (_, app) => {
    const config = await withApiStubs(app)(PREVIEW);

    expect(config).toEqual({
      base: '/shop/',
      plugins: [{ name: 'app' }, expect.objectContaining({ name: 'explore-api-stubs' })],
    });
  });

  it('passes the command and the mode to the config of the app', async () => {
    const config = await withApiStubs(({ command, mode }) => ({ base: `/${command}/${mode}/` }))(
      PREVIEW,
    );

    expect(config.base).toBe('/serve/production/');
  });
});

it('adds the stubs to the config of this app', async () => {
  const config = await exploreConfig(PREVIEW);
  const plugins: unknown[] = (config.plugins ?? []).flat();

  expect(plugins).toContainEqual(expect.objectContaining({ name: 'explore-api-stubs' }));
  expect(plugins.length).toBeGreaterThan(1);
});
