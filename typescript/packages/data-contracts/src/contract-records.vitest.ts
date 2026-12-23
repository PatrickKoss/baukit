import type { JsonValue, StoredRecord } from './contracts.js';

export type ContractStoreFactory<TStore> = () => Promise<TStore> | TStore;

/** Canonical JSON-shaped record supplied to adapter contract suites. */
export interface ContractTestRecord extends StoredRecord {
  readonly label: string;
  readonly payload: JsonValue;
}

export const RECORDS = {
  first: { id: 'b', label: 'second', payload: { position: 2 } },
  before: { id: 'a', label: 'inserted before cursor', payload: null },
  second: { id: 'c', label: 'third', payload: [3] },
  third: { id: 'd', label: 'fourth', payload: true },
} as const satisfies Record<string, ContractTestRecord>;
