import {
  createSuiteNativeIntentValidator,
  suiteReturnUrl,
  type SuiteReturnPolicy,
} from './urls.js';

/**
 * Maps a native intent such as `alpha://suite/linked?code=1` to the route `/suite/linked?code=1`.
 * Returns `null` for every other intent, which the product handles itself.
 */
export function suiteIntentRoute(scheme: string, intent: string): string | null {
  if (!createSuiteNativeIntentValidator(scheme)(intent)) return null;
  const [address = ''] = intent.split('#', 1);
  const queryStart = address.indexOf('?');
  const path = queryStart === -1 ? address : address.slice(0, queryStart);
  const query = queryStart === -1 ? '' : address.slice(queryStart);
  return `${path.endsWith('/linked') ? '/suite/linked' : '/suite/authorize'}${query}`;
}

/** Rebuilds the callback URL from a router's parameters. Repeated parameters stay repeated. */
export function suiteLinkedUrl(
  policy: SuiteReturnPolicy,
  params: Readonly<Record<string, string | readonly string[] | undefined>>,
): string {
  const query = new URLSearchParams();
  for (const [key, value] of Object.entries(params)) {
    if (value === undefined) continue;
    for (const item of typeof value === 'string' ? [value] : value) query.append(key, item);
  }
  return `${suiteReturnUrl(policy)}?${query.toString()}`;
}
