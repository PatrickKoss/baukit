import { expectTypeOf, it } from 'vitest';

import type { ApiAnswer, ApiCall, RefusalAnswer, SuccessAnswer, SuccessBody } from './testing.js';

interface Item {
  id: string;
  name: string;
}
interface Json<Body> {
  headers: Record<string, unknown>;
  content: { 'application/json': Body };
}
interface Empty {
  headers: Record<string, unknown>;
  content?: never;
}
interface ApiPaths {
  '/items': {
    get: { responses: { 200: Json<Item[]>; 401: Json<{ error: string }> } };
    post: { responses: { 201: Json<Item>; 202: Empty } };
    delete?: never;
  };
  '/items/{id}': { delete: { responses: { 204: Empty } }; get?: never };
  '/items/{id}/copies/{copy}': { get: { responses: { 200: Json<{ copy: number }> } } };
}

it('names the methods and paths of the API document', () => {
  expectTypeOf<'GET /items'>().toExtend<ApiCall<ApiPaths>>();
  expectTypeOf<'DELETE /items/item-1'>().toExtend<ApiCall<ApiPaths>>();
  expectTypeOf<'GET /items/item-1/copies/2'>().toExtend<ApiCall<ApiPaths>>();
  expectTypeOf<'DELETE /items'>().not.toExtend<ApiCall<ApiPaths>>();
  expectTypeOf<'GET /items/item-1'>().not.toExtend<ApiCall<ApiPaths>>();
  expectTypeOf<'GET /unknown'>().not.toExtend<ApiCall<ApiPaths>>();
});

it('accepts only the declared success of a call', () => {
  type List = SuccessAnswer<ApiPaths, 'GET /items'>;
  expectTypeOf<{ status: 200; body: Item[] }>().toExtend<List>();
  expectTypeOf<{ status: 200; body: { items: Item[] } }>().not.toExtend<List>();
  expectTypeOf<{ status: 200; body: Omit<Item, 'name'>[] }>().not.toExtend<List>();
  expectTypeOf<{ status: 401; body: { error: string } }>().not.toExtend<List>();

  type Create = SuccessAnswer<ApiPaths, 'POST /items'>;
  expectTypeOf<{ status: 201; body: Item }>().toExtend<Create>();
  expectTypeOf<{ status: 202 }>().toExtend<Create>();
  expectTypeOf<{ status: 201 }>().not.toExtend<Create>();

  type Remove = SuccessAnswer<ApiPaths, 'DELETE /items/item-1'>;
  expectTypeOf<{ status: 204 }>().toExtend<Remove>();
  expectTypeOf<{ status: 200; body: Record<string, never> }>().not.toExtend<Remove>();
});

it('takes readonly test data for a body', () => {
  type List = SuccessBody<ApiPaths, 'GET /items'>;
  expectTypeOf<readonly [{ readonly id: 'a'; readonly name: 'TEA' }]>().toExtend<List>();
  expectTypeOf<readonly [{ readonly id: 'a' }]>().not.toExtend<List>();
});

it('also answers from the query, with a refusal or with something unreadable', () => {
  type Answer = ApiAnswer<ApiPaths, 'GET /items'>;
  expectTypeOf<RefusalAnswer>().toExtend<Answer>();
  expectTypeOf<{ kind: 'unreadable'; status: 200; body: string }>().toExtend<Answer>();
  expectTypeOf<(query: URLSearchParams) => { status: 200; body: Item[] }>().toExtend<Answer>();
  expectTypeOf<(query: URLSearchParams) => { status: 200; body: string }>().not.toExtend<Answer>();
});
