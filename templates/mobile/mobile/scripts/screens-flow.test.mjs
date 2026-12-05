import assert from 'node:assert/strict';
import { test } from 'node:test';

import { screensFlow, staticScreens } from './screens-flow.mjs';

const TYPES = [
  '      hrefInputParams: { pathname: Router.RelativePathString, params?: Router.UnknownInputParams }',
  '{ pathname: `/_sitemap`; params?: Router.UnknownInputParams; }',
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

test('types without routes are an error', () => {
  assert.throws(() => staticScreens('export {};'), /hrefInputParams/);
});
