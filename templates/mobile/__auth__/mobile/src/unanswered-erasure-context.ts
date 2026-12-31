import { createContext } from 'react';
import type { ClosableScopedPersistence } from '@baukit/data-contracts';
import type { SessionPersistence } from '@baukit/data-contracts/react';

export type UnansweredErasures = Pick<
  SessionPersistence<ClosableScopedPersistence>,
  'hasUnansweredErasure' | 'deleteUnansweredErasures'
>;

/** `undefined` until local data is available. The sign-in screen then shows no notice. */
export const UnansweredErasureContext = createContext<UnansweredErasures | undefined>(undefined);
