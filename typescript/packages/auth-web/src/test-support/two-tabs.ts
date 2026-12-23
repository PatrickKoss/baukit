import type { BrowserSessionClient, SessionExpiredReason } from '../index.js';
import { ChannelHub, jsonResponse, type Browser, type Tab } from './browser-session.js';
import { LIFETIME_MS, setup, signIn } from './session-backend.js';

export function after<T>(milliseconds: number, answer: () => T): Promise<T> {
  return new Promise((resolve) => {
    setTimeout(() => {
      resolve(answer());
    }, milliseconds);
  });
}

export const ended = (): Response => new Response(null, { status: 204 });

export interface TwoTabs {
  readonly browser: Browser;
  readonly server: ReturnType<typeof setup>['server'];
  readonly now: () => number;
  readonly jar: { cookie: string | undefined };
  readonly issue: (subject: string) => () => Response;
  readonly deleteCookie: () => Response;
  readonly openTab: (options?: { readonly waits?: boolean }) => Tab;
  readonly follow: (client: BrowserSessionClient) => SessionExpiredReason[];
  readonly signInAs: (subject: string, tab?: Tab) => Promise<BrowserSessionClient>;
  readonly first: BrowserSessionClient;
  readonly reasons: SessionExpiredReason[];
}

/** Two tabs of one browser with one cookie, which every answer of the backend sets or deletes. */
export async function twoTabs(): Promise<TwoTabs> {
  const { browser, server, now } = setup();
  const hub = new ChannelHub('task');
  const jar: { cookie: string | undefined } = { cookie: undefined };
  const issue = (subject: string) => () => {
    jar.cookie = `cookie of ${subject}`;
    return jsonResponse({
      accessToken: `${subject}-token`,
      expiresAt: now() + LIFETIME_MS,
      subject,
    });
  };
  const deleteCookie = () => {
    jar.cookie = undefined;
    return ended();
  };
  const openTab = (options: { readonly waits?: boolean } = {}): Tab => {
    const tab = browser.tab(options);
    return { ...tab, environment: { ...tab.environment, openChannel: hub.open } };
  };
  const follow = (client: BrowserSessionClient) => {
    const reasons: SessionExpiredReason[] = [];
    client.onSessionExpired(({ reason }) => reasons.push(reason));
    return reasons;
  };
  const signInAs = (subject: string, tab = openTab()) => {
    server.exchange = issue(subject);
    return signIn(tab);
  };
  const first = await signInAs('user-1');
  const reasons = follow(first);
  return {
    browser,
    server,
    now,
    jar,
    issue,
    deleteCookie,
    openTab,
    follow,
    signInAs,
    first,
    reasons,
  };
}
