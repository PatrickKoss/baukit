import { checkStorageDifferential } from '@baukit/data-contracts/differential';

import type { Case, CaseContext } from './harness';

export const differentialCases: readonly Case[] = [
  {
    name: 'returns what InMemoryStore returns on generated command streams',
    run: async ({ makeStore }: CaseContext): Promise<void> => {
      await checkStorageDifferential(makeStore);
    },
  },
];
