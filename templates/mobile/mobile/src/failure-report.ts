import type { TelemetryClient } from '@baukit/telemetry-native';

const MAX_CAUSES = 5;

function causeNames(error: unknown): string {
  const names: string[] = [];
  let cause = error;
  while (cause instanceof Error && names.length < MAX_CAUSES) {
    const code: unknown = Reflect.get(cause, 'code');
    names.push(typeof code === 'string' ? `${cause.name} ${code}` : cause.name);
    cause = cause.cause;
  }
  return names.length === 0 ? 'unknown' : names.join(', ');
}

/**
 * Reports a failure of the storage on the device. The report holds only names and codes, because the
 * message of an error can contain the profile ID or the name of its database.
 */
export function reportStorageFailure(
  telemetry: Pick<TelemetryClient, 'captureError'>,
  failure: {
    readonly message: string;
    readonly error: unknown;
    readonly componentName: string;
  },
): void {
  const report = new Error(failure.message);
  report.name = causeNames(failure.error);
  void telemetry.captureError(report, { componentName: failure.componentName });
}
