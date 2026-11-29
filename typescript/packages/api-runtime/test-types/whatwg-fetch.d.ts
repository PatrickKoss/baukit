/** whatwg-fetch ships no types; the tests use its `Response`, the React Native global. */
declare module 'whatwg-fetch' {
  export const Response: typeof globalThis.Response;
}
