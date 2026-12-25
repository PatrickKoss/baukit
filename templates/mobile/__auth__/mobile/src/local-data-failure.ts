import type {
  ClosableScopedPersistence,
  ScopedPersistenceLifecycleState,
} from '@baukit/data-contracts';
import type { TelemetryClient } from '@baukit/telemetry-native';

const MAX_CAUSES = 5;

function causeNames(error: Error): string {
  const names: string[] = [];
  let cause: unknown = error;
  while (cause instanceof Error && names.length < MAX_CAUSES) {
    const code: unknown = Reflect.get(cause, 'code');
    names.push(typeof code === 'string' ? `${cause.name} ${code}` : cause.name);
    cause = cause.cause;
  }
  return names.join(', ');
}

/**
 * Reports why local data did not open or was not erased. The report holds only names and codes,
 * because the message of an error can contain the profile ID or the name of its database.
 */
export function reportLocalDataFailure(
  state: ScopedPersistenceLifecycleState<ClosableScopedPersistence>,
  telemetry: Pick<TelemetryClient, 'captureError'>,
): void {
  if (state.status !== 'blocked' || state.reason === 'session-expired') return;
  if (state.reason === 'profile-erased' && state.cleanup !== 'failed') return;
  const report = new Error('Local data is blocked.');
  report.name = causeNames(state.error);
  void telemetry.captureError(report, { componentName: `local data ${state.reason}` });
}
