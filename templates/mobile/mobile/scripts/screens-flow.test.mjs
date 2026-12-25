import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';

import { screensFlow, skippedPaths, staticScreens } from './screens-flow.mjs';

const TYPES = [
  '      hrefInputParams: { pathname: Router.RelativePathString, params?: Router.UnknownInputParams }',
  '{ pathname: `/_sitemap`; params?: Router.UnknownInputParams; }',
  '{ pathname: `/+not-found`, params: Router.UnknownInputParams & {  } }',
  "{ pathname: `${'/(auth)'}/sign-in` | `/sign-in`; params?: Router.UnknownInputParams; }",
  "{ pathname: `${'/(tabs)'}` | `/`; params?: Router.UnknownInputParams; }",
  "{ pathname: `${'/(auth)'}` | `/`; params?: Router.UnknownInputParams; }",
  '{ pathname: `/new-screen`; params?: Router.UnknownInputParams; }',
  '{ pathname: `/items/[id]`, params: Router.UnknownInputParams & { id: string | number; } };',
].join(' | ');

test('every static screen is listed and dynamic routes are not', () => {
  assert.deepEqual(staticScreens(TYPES), [
    { path: '/', signedOut: false },
    { path: '/new-screen', signedOut: false },
    { path: '/sign-in', signedOut: true },
  ]);
});

test('the flow opens signed-out screens before it signs in', () => {
  const flow = screensFlow(staticScreens(TYPES));
  const signIn = flow.indexOf('shared/sign-in.yaml');
  assert.ok(flow.indexOf('SCREEN: /sign-in\n') < signIn);
  assert.ok(flow.indexOf('SCREEN: /new-screen\n') > signIn);
});

test('the flow carries the tags of both platforms', () => {
  const [header] = screensFlow(staticScreens(TYPES)).split('\n---\n');
  assert.match(header, /\ntags:\n {2}- android\n {2}- ios$/);
});

test('types without routes are an error', () => {
  assert.throws(() => staticScreens('export {};'), /hrefInputParams/);
});

test('redirect and callback routes listed in screens-skip.txt are left out', () => {
  const skipped = skippedPaths('# redirects, no screen marker\n/new-screen\n\n');
  assert.deepEqual(staticScreens(TYPES, skipped), [
    { path: '/', signedOut: false },
    { path: '/sign-in', signedOut: true },
  ]);
});

test('the product keeps a screens-skip.txt that parses', async () => {
  const text = await readFile(new URL('../.maestro/screens-skip.txt', import.meta.url), 'utf8');
  assert.ok(skippedPaths(text) instanceof Set);
});
