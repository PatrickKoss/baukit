import { describe, expect, it } from 'vitest';

import { qaConfig, type QaApiStub } from '../qa.config.ts';
import {
  EXPLORE_STUBS,
  findStub,
  isApiCall,
  stubMatchesMethod,
  stubsInMatchOrder,
} from './stubs.ts';

const ORIGIN = 'http://localhost:4173';

describe('findStub', () => {
  it.each([
    ['**/items', '/items', true],
    ['**/items', '/v1/items', true],
    ['**/items', '/items/7', false],
    ['**/items', '/items?limit=2', false],
    ['**/items*', '/items?limit=2', true],
    ['**/items/*', '/items/7', true],
    ['**/items/*', '/items/7/notes', false],
    ['**/{me,items}', '/me', true],
    ['**/{me,items}', '/you', false],
    ['**/a.json', '/axjson', false],
  ])('matches %s against %s like page.route does: %s', (url, path, matches) => {
    const stub = { url, status: 200, body: {} };

    expect(findStub(ORIGIN + path, [stub])).toBe(matches ? stub : undefined);
  });

  it('matches a stub with a method only for that method', () => {
    const postStub: QaApiStub = { url: '**/items', method: 'POST', status: 201, body: { id: '1' } };

    expect(findStub(`${ORIGIN}/items`, [postStub], 'POST')).toBe(postStub);
    expect(findStub(`${ORIGIN}/items`, [postStub], 'GET')).toBeUndefined();
    expect(findStub(`${ORIGIN}/items`, [postStub])).toBeUndefined();
  });

  it('matches a stub without a method for every method', () => {
    const anyStub: QaApiStub = { url: '**/items', status: 200, body: [] };

    expect(findStub(`${ORIGIN}/items`, [anyStub], 'GET')).toBe(anyStub);
    expect(findStub(`${ORIGIN}/items`, [anyStub], 'POST')).toBe(anyStub);
    expect(findStub(`${ORIGIN}/items`, [anyStub], 'DELETE')).toBe(anyStub);
  });

  it('falls through to a later stub when the method does not match', () => {
    const postStub: QaApiStub = { url: '**/items', method: 'POST', status: 201, body: 'created' };
    const getStub: QaApiStub = { url: '**/items', method: 'GET', status: 200, body: 'listed' };
    const fallbackStub: QaApiStub = { url: '**/items', status: 200, body: 'any' };

    expect(findStub(`${ORIGIN}/items`, [postStub, getStub], 'GET')).toBe(getStub);
    expect(findStub(`${ORIGIN}/items`, [postStub, fallbackStub], 'DELETE')).toBe(fallbackStub);
    expect(findStub(`${ORIGIN}/items`, [postStub, getStub], 'DELETE')).toBeUndefined();
  });
});

describe('stubMatchesMethod', () => {
  it('accepts any method when stub.method is unset and matches case-insensitively when set', () => {
    expect(stubMatchesMethod({}, 'GET')).toBe(true);
    expect(stubMatchesMethod({}, undefined)).toBe(true);
    expect(stubMatchesMethod({ method: 'PATCH' }, 'PATCH')).toBe(true);
    expect(stubMatchesMethod({ method: 'PATCH' }, 'patch')).toBe(true);
    expect(stubMatchesMethod({ method: 'PATCH' }, 'POST')).toBe(false);
    expect(stubMatchesMethod({ method: 'PATCH' }, undefined)).toBe(false);
  });
});

describe('isApiCall', () => {
  it.each([
    ['a fetch', { 'sec-fetch-dest': 'empty', accept: '*/*' }, true],
    ['a page', { 'sec-fetch-dest': 'document', accept: 'text/html' }, false],
    [
      'a page that a service worker fetches',
      { 'sec-fetch-dest': 'empty', accept: 'text/html,*/*' },
      false,
    ],
    ['a request without headers', {}, false],
  ])('says for %s: %j is %s', (_name, headers, expected) => {
    expect(isApiCall(headers)).toBe(expected);
  });
});

describe('stubsInMatchOrder', () => {
  const answer = (url: string, body: string) => ({ url, status: 200, body });
  const stubs = stubsInMatchOrder({
    apiStubs: [answer('**/items', 'first'), answer('**/items', 'last')],
    routes: [{ apiStubs: [answer('**/items', 'route')] }, {}],
    routeStates: [{ apiStubs: [answer('**/items/missing', 'route state')] }],
    overlays: [],
    submits: [],
  });

  it.each([
    ['/items', 'last'],
    ['/items/missing', 'route state'],
  ])('answers %s with the %s stub', (path, body) => {
    expect(findStub(ORIGIN + path, stubs)?.body).toBe(body);
  });
});

describe('EXPLORE_STUBS', () => {
  it('answers every stubbed path of the browser specs', () => {
    const calls = qaConfig.apiStubs.map(({ method, url }) => ({
      method,
      path: url.replace('**', ORIGIN).replace('*', 'x'),
    }));

    expect(
      calls.filter(({ method, path }) => findStub(path, EXPLORE_STUBS, method) === undefined),
    ).toEqual([]);
  });
});
