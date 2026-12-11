import {
  createContext,
  createElement,
  useContext,
  useSyncExternalStore,
  type ReactNode,
} from 'react';
import { createFlagStore, type FlagStore } from './store.js';
import type { FlagValue } from './types.js';

const emptyStore = createFlagStore();
const FlagStoreContext = createContext<FlagStore>(emptyStore);

export interface FlagStoreProviderProps {
  readonly store: FlagStore;
  readonly children?: ReactNode;
}

/** Makes `store` the source of `useFlag` below it. Without a provider every flag reads its default. */
export function FlagStoreProvider({ store, children }: FlagStoreProviderProps): ReactNode {
  return createElement(FlagStoreContext.Provider, { value: store }, children);
}

/** The flag's value, typed like `fallback`. A missing flag or one of another type reads `fallback`. */
export function useFlag<T extends FlagValue>(key: string, fallback: T): T {
  const store = useContext(FlagStoreContext);
  useSyncExternalStore(store.subscribe, store.version, store.version);
  return store.evaluate(key, fallback).value;
}
