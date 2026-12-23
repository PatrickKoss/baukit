const CALLBACK_PARAMETERS = [
  'code',
  'state',
  'session_state',
  'iss',
  'error',
  'error_description',
  'error_uri',
] as const;

/** Whether `url` is the redirect URI with an answer of the identity provider. */
export function isCallbackAddress(url: URL, redirectUri: string): boolean {
  const redirect = new URL(redirectUri);
  return (
    url.origin === redirect.origin &&
    url.pathname === redirect.pathname &&
    ['code', 'state', 'error', 'iss', 'session_state'].some((name) => url.searchParams.has(name))
  );
}

export function withoutCallbackParameters(url: URL): URL {
  const clean = new URL(url);
  for (const parameter of CALLBACK_PARAMETERS) clean.searchParams.delete(parameter);
  return clean;
}
