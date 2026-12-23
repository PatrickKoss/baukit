export type { AuthorizationFailureReason } from '@baukit/api-runtime/authorization-failure';
export { BrowserSessionClient, type BrowserSessionClientConfig } from './browser-session-client.js';
export type {
  AccountHint,
  BrowserSessionEnvironment,
  IssuedSession,
  SessionChannel,
  SessionLocks,
} from './browser-session-support.js';
export {
  appearanceStateDecoration,
  type AppearanceMode,
  type AppearanceState,
  type LoginEntry,
  type LoginOptions,
} from './login-options.js';
export {
  OidcClient,
  type AuthorizationCallback,
  type OidcClientConfig,
  type OidcClientEnvironment,
  type OidcProviderMetadata,
  type PkceAuthorizationRequest,
} from './oidc-client.js';
export {
  OidcError,
  safeAuthErrorMessage,
  type OidcErrorCode,
} from '@baukit/api-runtime/oidc-error';
export { buildAuthorizationUrl, normalizeIssuer } from './oidc-helpers.js';
export { routedSessionEnvironment } from './routed-environment.js';
export { BROWSER_SESSION_HEADER, BROWSER_SESSION_PATH } from './session-backend.js';
export type {
  ClearSessionOptions,
  ErasedProfile,
  LogoutOptions,
  SessionAccount,
  SessionExpiredEvent,
  SessionExpiredListener,
  SessionExpiredReason,
} from './session-events.js';
