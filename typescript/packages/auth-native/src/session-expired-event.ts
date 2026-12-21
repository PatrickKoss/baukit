import type {
  ErasedProfile,
  SessionExpiredEvent,
  SessionExpiredReason,
} from './native-oidc-types.js';

export function sessionExpiredEvent(
  reason: SessionExpiredReason,
  erased?: ErasedProfile,
): SessionExpiredEvent {
  return { type: 'session-expired', reason, ...(erased === undefined ? {} : { erased }) };
}
