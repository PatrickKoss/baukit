import { expect } from 'vitest';

import {
  InMemoryScopedPersistenceRegistryStore,
  listScopedPersistenceRegistryEntries,
  ScopedPersistenceLifecycle,
  type ScopedPersistenceLifecycleOptions,
  type TokenAccount,
} from '../index.js';

export const NAMESPACE = 'example';
const ISSUER = 'https://issuer.example.test';
export const DAY = 86_400;

export function account(
  subject: string,
  tokenIssuedAt: number,
  more: Partial<TokenAccount> = {},
): TokenAccount {
  const tokenId = `${subject}-${String(tokenIssuedAt)}`;
  return { issuer: ISSUER, subject, tokenIssuedAt, tokenId, ...more };
}

interface Partition {
  close(): Promise<void>;
}
type Options = Partial<ScopedPersistenceLifecycleOptions<Partition>>;

interface Device {
  readonly partitions: Map<string, string>;
  readonly registry: InMemoryScopedPersistenceRegistryStore;
  readonly start: (options?: Options) => ScopedPersistenceLifecycle<Partition>;
  /** The subjects that still have a partition, after a check that the registry lists the same. */
  readonly left: () => Promise<readonly string[]>;
}

/** The storage of one device. Every `start` is a new process or a new tab on it. */
export function device(): Device {
  const partitions = new Map<string, string>();
  const registry = new InMemoryScopedPersistenceRegistryStore();
  const start = (options: Options = {}) =>
    new ScopedPersistenceLifecycle({
      namespace: NAMESPACE,
      registry,
      open: ({ subject, storeName }) => {
        partitions.set(storeName, subject);
        return Promise.resolve({ close: () => Promise.resolve() });
      },
      erase: ({ storeName }) => {
        partitions.delete(storeName);
        return Promise.resolve();
      },
      resetUserScopedState: () => undefined,
      ...options,
    });
  const left = async () => {
    const entries = await listScopedPersistenceRegistryEntries({ namespace: NAMESPACE, registry });
    const subjects = [...partitions.values()].sort();
    expect(entries.map(({ subject }) => subject).sort()).toEqual(subjects);
    return subjects;
  };
  return { partitions, registry, start, left };
}

export async function deviceWithTwoAccounts(): Promise<Device> {
  const disk = device();
  const app = disk.start();
  await app.selectSubject('profile-a', account('a', DAY));
  await app.selectSubject('profile-b', account('b', DAY));
  await app.clear();
  return disk;
}
