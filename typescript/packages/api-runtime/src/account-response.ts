const BODY_READERS = ['arrayBuffer', 'blob', 'bytes', 'formData', 'json', 'text'];

/**
 * Makes the readers of `response` and of its clones call `check` once the body is there, so a throw of
 * `check` replaces the body. It changes `response` itself, because a new `Response` cannot carry the
 * stream of `expo/fetch`. A caller that reads `response.body` itself is not checked.
 */
export function checkBodyReads(response: Response, check: () => void): Response {
  for (const name of BODY_READERS) {
    const read: unknown = Reflect.get(response, name);
    if (typeof read !== 'function') continue;
    replaceMethod(response, name, async () => {
      const body: unknown = await Reflect.apply(read, response, []);
      check();
      return body;
    });
  }
  const clone: unknown = Reflect.get(response, 'clone');
  if (typeof clone === 'function') {
    replaceMethod(response, 'clone', () =>
      checkBodyReads(Reflect.apply(clone, response, []) as Response, check),
    );
  }
  return response;
}

function replaceMethod(response: Response, name: string, value: () => unknown): void {
  Reflect.defineProperty(response, name, { configurable: true, value, writable: true });
}
