import { act, renderHook, type RenderHookResult } from '@testing-library/react';
import { StrictMode, type ReactNode } from 'react';
import { vi, type Mock } from 'vitest';
import type { SuiteRuntime } from '../index.js';
import { SuiteRuntimeProvider } from '../react.js';
import { FakeSuiteServer, memoryOAuthStorage, runtimeFixture, settle } from './fixture.js';

export async function settled(): Promise<void> {
  await act(settle);
}

export interface TestPage<T> {
  readonly server: FakeSuiteServer;
  readonly navigate: Mock<(url: string) => void>;
  readonly storage: ReturnType<typeof memoryOAuthStorage>;
  readonly signInAs: (subject: string | null) => void;
  readonly runtime: () => SuiteRuntime;
  readonly setRestoring: (value: boolean) => void;
  readonly mount: () => RenderHookResult<T, unknown>;
}

/** A product page with one account at a time, as a provider under an auth context renders it. */
export function renderPage<T>(
  useHook: (signedIn: boolean, restoring: boolean) => T,
  strict = false,
): TestPage<T> {
  const server = new FakeSuiteServer();
  const navigate = vi.fn<(url: string) => void>();
  const storage = memoryOAuthStorage();
  let subject: string | null = null;
  let runtime: SuiteRuntime;
  let restoring = false;
  function signInAs(next: string | null): void {
    subject = next;
    runtime = runtimeFixture(server, {
      isCurrentIdentity: () => next !== null && subject === next,
      navigate,
      storage,
    });
  }
  signInAs(null);
  const wrapper = ({ children }: { readonly children: ReactNode }): ReactNode => {
    const page = <SuiteRuntimeProvider runtime={runtime}>{children}</SuiteRuntimeProvider>;
    return strict ? <StrictMode>{page}</StrictMode> : page;
  };
  return {
    server,
    navigate,
    storage,
    signInAs,
    runtime: () => runtime,
    setRestoring: (value: boolean) => {
      restoring = value;
    },
    mount: () => renderHook(() => useHook(subject !== null, restoring), { wrapper }),
  };
}
