import {
  browserSessionEnvironment,
  type BrowserSessionEnvironment,
} from './browser-session-support.js';
import { isCallbackAddress, withoutCallbackParameters } from './callback-address.js';

/**
 * The environment of a `BrowserSessionClient` in an app whose router reads the address when it loads and
 * writes it back later, such as Expo Router. Call it before the router loads. It takes the answer of the
 * identity provider out of the address at once and keeps it in memory for `handleCallback()`.
 */
export function routedSessionEnvironment(
  redirectUri: string,
  base: BrowserSessionEnvironment = browserSessionEnvironment(),
): BrowserSessionEnvironment {
  const address = new URL(base.currentUrl());
  let answer = isCallbackAddress(address, redirectUri) ? address.toString() : undefined;
  if (answer !== undefined) base.replaceUrl(withoutCallbackParameters(address).toString());
  return {
    ...base,
    currentUrl: () => answer ?? base.currentUrl(),
    replaceUrl: (url) => {
      if (answer === undefined) base.replaceUrl(url);
      answer = undefined;
    },
  };
}
