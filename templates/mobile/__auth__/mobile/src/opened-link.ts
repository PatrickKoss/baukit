import { Linking, Platform } from 'react-native';
import { ignoreFailure } from '@baukit/async';

import { appScheme } from './app-scheme';
import { forgetRoute, readKeptRoute } from './kept-route';
import { parseAppRoute, type AppRoute } from './routes';

const START_ROUTE = '/';

/** A route with the query of its link. The query can hold a one-time code, so never log or store it. */
type LinkHref = AppRoute | `${AppRoute}?${string}`;

/**
 * A link that opened the app. `missed` says that Expo Router opened the start screen instead,
 * because Android reported the link too late or an earlier process received it.
 */
export interface OpenedLink {
  readonly route: AppRoute;
  readonly href: LinkHref;
  readonly missed: boolean;
}

/**
 * When Android creates the activity anew, it reports a used link again, also to the next account.
 * This is the link that started the app, or the last one the running app received if the
 * `MainActivity` calls `setIntent` for it. `none` says that no session has seen the link yet.
 */
interface UsedLink {
  readonly route: AppRoute;
  readonly href: LinkHref;
  readonly session: 'none' | 'running' | 'ended';
}

type Redirect = (path: string) => string;

let openedLink: OpenedLink | null = null;
let changes = 0;
let startLink: UsedLink | null = null;
let laterLink: UsedLink | null = null;
const listeners = new Set<() => void>();

function setOpenedLink(next: OpenedLink | null): void {
  changes += 1;
  if (next === openedLink) return;
  openedLink = next;
  for (const listener of listeners) listener();
}

function linkPath(link: string): string {
  const [address = ''] = link.split(/[?#]/, 1);
  const scheme = `${appScheme()}://`;
  const path = address.startsWith(scheme)
    ? address.slice(scheme.length)
    : address.replace(/^https?:\/\/[^/]*/u, '');
  return `/${path.replace(/^\/|\/$/gu, '')}`;
}

function linkQuery(link: string): string {
  const [address = ''] = link.split('#', 1);
  return address.split('?').slice(1).join('?');
}

function toOpenedLink(target: string, missed: boolean): OpenedLink | null {
  const route = parseAppRoute(linkPath(target));
  if (route === null || route === START_ROUTE) return null;
  const query = linkQuery(target);
  return { route, href: query === '' ? route : `${route}?${query}`, missed };
}

function usedLink(link: OpenedLink | null): UsedLink | null {
  if (link === null) return null;
  return [startLink, laterLink].find((used) => used?.href === link.href) ?? null;
}

function moveUsedLinks(from: UsedLink['session'], to: UsedLink['session']): void {
  const move = (used: UsedLink | null) =>
    used?.session === from ? { ...used, session: to } : used;
  startLink = move(startLink);
  laterLink = move(laterLink);
}

/** The link that the running app received while nobody was signed in, until a session opens it. */
function waitingLaterLink(): OpenedLink | null {
  return laterLink?.session === 'none' && laterLink.href === openedLink?.href ? openedLink : null;
}

/** A link that nobody owns yet, also when a page that needs no session shows it. */
function linkWithoutOwner(): OpenedLink | null {
  const used = [laterLink, startLink].find((link) => link?.session === 'none');
  return used == null ? null : { route: used.route, href: used.href, missed: true };
}

/** After a restart the app starts with the answer of the sign-in, and the link is only on the device. */
async function rememberKeptRoute(): Promise<void> {
  const asked = changes;
  const route = await readKeptRoute();
  if (asked === changes && route !== null) setOpenedLink({ route, href: route, missed: true });
}

function rememberStart(link: OpenedLink | null): void {
  const used = usedLink(link);
  if (waitingLaterLink() !== null && (link === null || used !== null)) return;
  const unowned = link === null ? linkWithoutOwner() : null;
  if (unowned !== null) {
    setOpenedLink(unowned);
    return;
  }
  if (used === null) laterLink = null;
  startLink =
    used ?? (link === null ? null : { route: link.route, href: link.href, session: 'none' });
  setOpenedLink(used?.session === 'ended' ? null : link);
  if (openedLink === null) void rememberKeptRoute();
}

async function rememberLateLink(redirect: Redirect): Promise<void> {
  const asked = changes;
  const link = await Linking.getInitialURL();
  if (asked === changes) rememberStart(link === null ? null : toOpenedLink(redirect(link), true));
}

/**
 * Keeps the link that started the app in memory, without its fragment, or the route that waited for
 * the sign-in when the system ended the app. On Android `usePathname` says `/` until a screen has
 * rendered, and Expo Router starts with `/` when the link takes longer than 150 ms.
 * https://github.com/expo/expo/blob/main/packages/expo-router/src/fork/useLinking.native.ts
 */
export function rememberStartLink(path: string, target: string, redirect: Redirect): void {
  if (Platform.OS === 'web') return;
  if (Platform.OS === 'android' && linkPath(path) === START_ROUTE) {
    setOpenedLink(waitingLaterLink());
    void ignoreFailure(rememberLateLink(redirect), 'without a link the start screen stays');
  } else {
    rememberStart(toOpenedLink(target, false));
  }
}

/**
 * Keeps a link that the running app receives, without its fragment, and returns it. `null` stands for
 * a link that the app must not keep. It leaves the kept one.
 */
export function rememberLaterLink(target: string): OpenedLink | null {
  if (Platform.OS === 'web') return null;
  const link = toOpenedLink(target, false);
  if (link === null) return null;
  laterLink = { route: link.route, href: link.href, session: 'none' };
  if (startLink?.session === 'none') startLink = { ...startLink, session: 'ended' };
  if (startLink?.href === link.href) startLink = laterLink;
  setOpenedLink(link);
  return link;
}

export function getOpenedLink(): OpenedLink | null {
  return openedLink;
}

/** Drops the link, because the app has opened it or something newer. */
export function consumeOpenedLink(): void {
  if (openedLink !== null) moveUsedLinks('none', 'running');
  setOpenedLink(null);
  forgetRoute();
}

/** Drops the link, because a page that needs no session shows it. It has no owner until the sign-in. */
export function showOpenedLink(): void {
  setOpenedLink(null);
  forgetRoute();
}

/** Gives the link on a page that needs no session to the account that signed in there. */
export function claimShownLink(): void {
  if (openedLink === null) moveUsedLinks('none', 'running');
}

/** Drops the link when a session ends, so that the next account does not open it. */
export function endOpenedLink(): void {
  consumeOpenedLink();
  dropLinkOfEndedSession();
}

/** Drops a link that a session opened before it ended while no screen was there to notice. */
export function dropLinkOfEndedSession(): void {
  moveUsedLinks('running', 'ended');
  if (usedLink(openedLink)?.session === 'ended') setOpenedLink(null);
}

export function subscribeOpenedLink(listener: () => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}
