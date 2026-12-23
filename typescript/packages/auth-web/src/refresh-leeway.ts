const DEFAULT_REFRESH_LEEWAY_SECONDS = 30;
const MS_PER_SECOND = 1000;

export function refreshLeewayMs(seconds = DEFAULT_REFRESH_LEEWAY_SECONDS): number {
  if (!Number.isFinite(seconds) || seconds < 0) {
    throw new RangeError('OIDC refresh leeway must be a non-negative number.');
  }
  return seconds * MS_PER_SECOND;
}
