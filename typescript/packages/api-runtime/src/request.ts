export function cloneRequest(request: Request): Request | undefined {
  try {
    return request.clone();
  } catch {
    return undefined;
  }
}

export function createRequest(
  input: RequestInfo | URL,
  init: RequestInit | undefined,
  baseUrl: string,
  requestConstructor: typeof Request,
): Request {
  if (typeof input === 'string' || input instanceof URL) {
    return new requestConstructor(resolveApiUrl(input, baseUrl), init);
  }
  return new requestConstructor(input, init);
}

const BASE_RELATIVE_PATH = /^\/(?![/\\])/u;

/** Paths starting with a single `/` stay under the base path; `//host` and `/\host` do not. */
export function resolveApiUrl(input: string | URL, baseUrl: string): URL {
  if (input instanceof URL) return input;
  if (BASE_RELATIVE_PATH.test(input)) return new URL(`${baseUrl}${input}`);
  return new URL(input, `${baseUrl}/`);
}

/** True when `url` has the base origin and sits at or under the base path. */
export function isApiRequest(url: string, baseUrl: string): boolean {
  let target: URL;
  try {
    target = new URL(url);
  } catch {
    return false;
  }
  const base = new URL(baseUrl);
  if (target.origin !== base.origin) return false;
  const basePath = base.pathname.replace(/\/$/u, '');
  return (
    basePath === '' || target.pathname === basePath || target.pathname.startsWith(`${basePath}/`)
  );
}

export function createUuid(): string {
  // Runtime probe: React Native and older runtimes may lack `crypto` despite the DOM lib typing.
  const runtime: { readonly crypto?: Crypto } = globalThis;
  const cryptoApi = runtime.crypto;
  if (typeof cryptoApi?.randomUUID === 'function') {
    return cryptoApi.randomUUID();
  }

  const bytes = new Uint8Array(16);
  if (typeof cryptoApi?.getRandomValues === 'function') {
    cryptoApi.getRandomValues(bytes);
  } else {
    for (let index = 0; index < bytes.length; index += 1) {
      bytes[index] = Math.floor(Math.random() * 256);
    }
  }
  bytes[6] = ((bytes[6] ?? 0) & 0x0f) | 0x40;
  bytes[8] = ((bytes[8] ?? 0) & 0x3f) | 0x80;
  const hex = Array.from(bytes, (byte) => byte.toString(16).padStart(2, '0')).join('');
  return `${hex.slice(0, 8)}-${hex.slice(8, 12)}-${hex.slice(12, 16)}-${hex.slice(16, 20)}-${hex.slice(20)}`;
}
