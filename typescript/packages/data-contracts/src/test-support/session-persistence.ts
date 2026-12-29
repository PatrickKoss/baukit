import { renderHook, waitFor, type RenderHookResult } from '@testing-library/react';
import { vi, type Mock } from 'vitest';

import {
  InMemoryScopedPersistenceRegistryStore,
  type ProfileErasureMarkerStore,
  ScopedPersistenceLifecycle,
} from '../index.js';
import {
  useSessionPersistence,
  type PersistenceSession,
  type SessionExpiryClient,
  type SessionPersistence,
} from '../react.js';

const POLL_MS = 1;
const TOKEN = { issuer: 'https://issuer.example.test', tokenIssuedAt: 100, tokenId: 'token' };
export const ACCOUNT_A = { ...TOKEN, subject: 'account-a' };
export const ACCOUNT_B = { ...TOKEN, subject: 'account-b' };

type Listener = Parameters<SessionExpiryClient['subscribeSessionExpired']>[0];
export interface Persistence {
  readonly close: () => Promise<void>;
}

/** What the hook returned in one render. */
export interface SessionRender {
  readonly session: PersistenceSession;
  readonly state: SessionPersistence<Persistence>['state'];
}

interface LifecycleSetup {
  readonly lifecycle: ScopedPersistenceLifecycle<Persistence>;
  readonly close: Mock<() => Promise<void>>;
  readonly erase: Mock<(partition: unknown) => Promise<void>>;
}

type RenderedSession = LifecycleSetup &
  RenderHookResult<SessionPersistence<Persistence>, PersistenceSession> & {
    readonly renders: readonly SessionRender[];
  };

interface SessionEnds {
  readonly client: SessionExpiryClient;
  readonly end: Listener;
  readonly listeners: ReadonlySet<Listener>;
}

export function waitUntil(check: () => void): Promise<void> {
  return waitFor(check, { interval: POLL_MS });
}

export function createLifecycle(erasureMarker?: ProfileErasureMarkerStore): LifecycleSetup {
  const close = vi.fn(() => Promise.resolve());
  const erase = vi.fn((_partition: unknown) => Promise.resolve());
  const lifecycle = new ScopedPersistenceLifecycle({
    namespace: 'demo',
    ...(erasureMarker === undefined ? {} : { erasureMarker }),
    registry: new InMemoryScopedPersistenceRegistryStore(),
    open: () => Promise.resolve({ close }),
    erase,
    resetUserScopedState: () => undefined,
  });
  return { lifecycle, close, erase };
}

export function renderSession(
  initialProps: PersistenceSession,
  erasureMarker?: ProfileErasureMarkerStore,
): RenderedSession {
  const { lifecycle, close, erase } = createLifecycle(erasureMarker);
  const renders: SessionRender[] = [];
  const hook = renderHook(
    (session: PersistenceSession) => {
      const persistence = useSessionPersistence(lifecycle, session);
      renders.push({ session, state: persistence.state });
      return persistence;
    },
    { initialProps },
  );
  return { ...hook, lifecycle, close, erase, renders };
}

export function sessionExpiryClient(): SessionEnds {
  const listeners = new Set<Listener>();
  const client: SessionExpiryClient = {
    subscribeSessionExpired: (listener) => {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
  };
  const end: Listener = (event) => {
    for (const listener of listeners) listener(event);
  };
  return { client, end, listeners };
}
