import { Linking, Platform } from 'react-native';
import { ignoreFailure } from '@baukit/async';

import { appScheme } from './app-scheme';
import { parseAppRoute, type AppRoute } from './routes';

const START_ROUTE = '/';

/** A route with the query of its link. The query can hold a one-time code, so never log or store it. */
type LinkHref = AppRoute | `${AppRoute}?${string}`;

/**
 * A link that opened the app. `missed` says that Expo Router opened the start screen instead,
 * because Android reported the link too late.
 */
export interface OpenedLink {
  readonly route: AppRoute;
  readonly href: LinkHref;
  readonly missed: boolean;
}

/** Android reports the last link again when it creates the activity anew, also to the next account. */
interface LastLink {
  readonly href: LinkHref;
  readonly session: 'none' | 'running' | 'ended';
}

type Redirect = (path: string) => string;

let openedLink: OpenedLink | null = null;
let changes = 0;
let lastLink: LastLink | null = null;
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

function rememberStart(link: OpenedLink | null): void {
  if (link === null || link.href !== lastLink?.href) {
    lastLink = link === null ? null : { href: link.href, session: 'none' };
  }
  setOpenedLink(lastLink?.session === 'ended' ? null : link);
}

async function rememberLateLink(redirect: Redirect): Promise<void> {
  const asked = changes;
  const link = await Linking.getInitialURL();
  if (asked === changes) rememberStart(link === null ? null : toOpenedLink(redirect(link), true));
}

/**
 * Keeps the link that started the app in memory, without its fragment. On Android
 * `usePathname` says `/` until a screen has rendered, and Expo Router starts with `/` when the link
 * takes longer than 150 ms.
 * https://github.com/expo/expo/blob/main/packages/expo-router/src/fork/useLinking.native.ts
 */
export function rememberStartLink(path: string, target: string, redirect: Redirect): void {
  if (Platform.OS === 'web') return;
  if (Platform.OS === 'android' && linkPath(path) === START_ROUTE) {
    setOpenedLink(null);
    void ignoreFailure(rememberLateLink(redirect), 'without a link the start screen stays');
  } else {
    rememberStart(toOpenedLink(target, false));
  }
}

/** Keeps a link that the running app receives, without its fragment. Other links leave the kept one. */
export function rememberLaterLink(target: string): void {
  if (Platform.OS === 'web') return;
  const link = toOpenedLink(target, false);
  if (link === null) return;
  lastLink = { href: link.href, session: 'none' };
  setOpenedLink(link);
}

export function getOpenedLink(): OpenedLink | null {
  return openedLink;
}

/** Drops the link, because the app has opened it or something newer. */
export function consumeOpenedLink(): void {
  if (openedLink !== null && lastLink !== null) lastLink = { ...lastLink, session: 'running' };
  setOpenedLink(null);
}

/** Drops the link when a session ends, so that the next account does not open it. */
export function endOpenedLink(): void {
  consumeOpenedLink();
  dropLinkOfEndedSession();
}

/** Drops a link that a session opened before it ended while no screen was there to notice. */
export function dropLinkOfEndedSession(): void {
  if (lastLink?.session !== 'running') return;
  lastLink = { ...lastLink, session: 'ended' };
  if (openedLink !== null) setOpenedLink(null);
}

export function subscribeOpenedLink(listener: () => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}
