import { Linking, Platform } from 'react-native';
import { ignoreFailure } from '@baukit/async';

import { appScheme } from './app-scheme';
import { parseAppRoute, type AppRoute } from './routes';

const START_ROUTE = '/';

/** The link that started the app. `missed` says that Expo Router opened the start screen instead. */
export interface OpenedLink {
  readonly route: AppRoute;
  readonly missed: boolean;
}

type Redirect = (path: string) => string;

let openedLink: OpenedLink | null = null;
const listeners = new Set<() => void>();

function setOpenedLink(next: OpenedLink | null): void {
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

function toOpenedLink(target: string, missed: boolean): OpenedLink | null {
  const route = parseAppRoute(linkPath(target));
  return route === null || route === START_ROUTE ? null : { route, missed };
}

async function rememberLateLink(redirect: Redirect): Promise<void> {
  const link = await Linking.getInitialURL();
  const late = link === null ? null : toOpenedLink(redirect(link), true);
  if (late !== null) setOpenedLink(late);
}

/**
 * Keeps the route of the link that started the app on Android, without its query. There
 * `usePathname` says `/` until a screen has rendered, and Expo Router starts with `/` when the link
 * takes longer than 150 ms.
 * https://github.com/expo/expo/blob/main/packages/expo-router/src/fork/useLinking.native.ts
 */
export function rememberOpenedLink(path: string, target: string, redirect: Redirect): void {
  if (Platform.OS !== 'android') return;
  setOpenedLink(toOpenedLink(target, false));
  if (linkPath(path) === START_ROUTE) {
    void ignoreFailure(rememberLateLink(redirect), 'without a link the start screen stays');
  }
}

export function getOpenedLink(): OpenedLink | null {
  return openedLink;
}

export function forgetOpenedLink(): void {
  if (openedLink !== null) setOpenedLink(null);
}

export function subscribeOpenedLink(listener: () => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}
