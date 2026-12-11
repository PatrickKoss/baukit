import { useMemo, type ReactElement, type ReactNode } from 'react';
import { createFlagStore, type FlagValue } from '@baukit/flags-core';
import { FlagStoreProvider } from '@baukit/flags-core/react';

type FlagValues = Readonly<Record<string, FlagValue>>;

const NO_FLAG_VALUES: FlagValues = {};

interface AppFlagsProps {
  /** Values the server evaluated for this session. Without them every flag reads its default. */
  readonly values?: FlagValues;
  readonly children?: ReactNode;
}

/** Serves `useFlag` from `@baukit/flags-core/react` below it. The values stay in memory, never in storage. */
export function AppFlags({ values = NO_FLAG_VALUES, children }: AppFlagsProps): ReactElement {
  const store = useMemo(() => createFlagStore(values), [values]);
  return <FlagStoreProvider store={store}>{children}</FlagStoreProvider>;
}
