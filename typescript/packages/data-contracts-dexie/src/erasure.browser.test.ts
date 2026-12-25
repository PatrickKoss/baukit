import {
  ScopedPersistenceLifecycle,
  type TokenAccount,
  WebStorageScopedPersistenceRegistryStore,
} from '@baukit/data-contracts';
import type { ContractTestRecord } from '@baukit/data-contracts/vitest';
import { expect, it } from 'vitest';

import { dexiePartitionStorage, type DexieStore, openDexieStore } from './index.js';

const DELETED_PROFILE = 'deleted-profile';
const SELECTED_PROFILE = 'selected-profile';
const RECORD: ContractTestRecord = { id: 'note', label: 'note', payload: 1 };

/** The lifecycle of one tab. Tabs of one browser share localStorage and IndexedDB. */
function openTab(namespace: string) {
  return new ScopedPersistenceLifecycle<DexieStore<ContractTestRecord>>({
    namespace,
    registry: new WebStorageScopedPersistenceRegistryStore(() => localStorage, namespace),
    open: ({ storeName }) => openDexieStore<ContractTestRecord>(storeName),
    ...dexiePartitionStorage<ContractTestRecord>({ countUnsentChanges: () => Promise.resolve(0) }),
    resetUserScopedState: () => undefined,
  });
}

async function select(tab: ReturnType<typeof openTab>, subject: string, account?: TokenAccount) {
  const partition = await tab.selectSubject(subject, account);
  if (partition === undefined) throw new Error(`The partition of ${subject} did not open`);
  return partition;
}

async function databaseNames(): Promise<(string | undefined)[]> {
  return (await indexedDB.databases()).map(({ name }) => name);
}

it('deletes the database of a deleted profile while another profile is selected', async () => {
  const namespace = `baukit-erasure-${crypto.randomUUID()}`;
  const [reporting, other] = [openTab(namespace), openTab(namespace)];
  const deleted = await select(reporting, DELETED_PROFILE);
  await deleted.persistence.records.put(RECORD);
  const selected = await select(reporting, SELECTED_PROFILE);
  await selected.persistence.records.put(RECORD);
  await select(other, SELECTED_PROFILE);
  expect(await databaseNames()).toEqual(
    expect.arrayContaining([deleted.storeName, selected.storeName]),
  );

  await reporting.handleProfileErased(DELETED_PROFILE);

  const names = await databaseNames();
  expect(names).not.toContain(deleted.storeName);
  expect(names).toContain(selected.storeName);
  expect(localStorage.getItem(namespace)).not.toContain(DELETED_PROFILE);
  for (const tab of [reporting, other]) {
    expect(tab.state).toMatchObject({ status: 'ready', partition: { subject: SELECTED_PROFILE } });
    await expect(tab.current()?.persistence.records.get(RECORD.id)).resolves.toMatchObject(RECORD);
  }
  await Promise.all([reporting.clear(), other.clear()]);
});

function token(tokenIssuedAt: number): TokenAccount {
  const tokenId = `token-${String(tokenIssuedAt)}`;
  return { issuer: 'https://issuer.example.test', subject: 'account', tokenIssuedAt, tokenId };
}

it('deletes the database of a profile that was erased while it was open in a tab that ended', async () => {
  const namespace = `baukit-erasure-${crypto.randomUUID()}`;
  const ended = openTab(namespace);
  const deleted = await select(ended, DELETED_PROFILE, token(1));
  await deleted.persistence.records.put(RECORD);
  const report = { profileId: DELETED_PROFILE, account: token(2) };
  await expect(ended.handleAccountErased(report)).resolves.toBe('waits-for-close');
  expect(await databaseNames()).toContain(deleted.storeName);

  const tabs = [openTab(namespace), openTab(namespace)];
  await Promise.all(tabs.map((tab) => select(tab, SELECTED_PROFILE)));

  expect(await databaseNames()).not.toContain(deleted.storeName);
  expect(localStorage.getItem(namespace)).not.toContain(DELETED_PROFILE);
  await Promise.all(tabs.map((tab) => tab.clear()));
});

it('keeps the database of a reported profile that a newer token confirms', async () => {
  const namespace = `baukit-erasure-${crypto.randomUUID()}`;
  const ended = openTab(namespace);
  const reported = await select(ended, DELETED_PROFILE, token(1));
  await reported.persistence.records.put(RECORD);
  await ended.handleAccountErased({ profileId: DELETED_PROFILE, account: token(2) });

  const next = openTab(namespace);
  const kept = await select(next, DELETED_PROFILE, token(3));
  await expect(kept.persistence.records.get(RECORD.id)).resolves.toMatchObject(RECORD);
  await next.clear();

  expect(await databaseNames()).toContain(reported.storeName);
});
