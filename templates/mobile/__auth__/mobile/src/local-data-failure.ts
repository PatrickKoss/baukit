import type {
  ClosableScopedPersistence,
  ScopedPersistenceLifecycleState,
} from '@baukit/data-contracts';
import type { TelemetryClient } from '@baukit/telemetry-native';

import { reportStorageFailure } from './failure-report';

/** Reports why local data did not open or was not erased. */
export function reportLocalDataFailure(
  state: ScopedPersistenceLifecycleState<ClosableScopedPersistence>,
  telemetry: Pick<TelemetryClient, 'captureError'>,
): void {
  if (state.status !== 'blocked' || state.reason === 'session-expired') return;
  if (state.reason === 'profile-erased' && state.cleanup !== 'failed') return;
  reportStorageFailure(telemetry, {
    message: 'Local data is blocked.',
    error: state.error,
    componentName: `local data ${state.reason}`,
  });
}
