import { isOneOf, isSafeInteger, isStringArray } from '@baukit/type-guards';

import { changedAskFirst, newAskFirst, type AskFirstChoices } from './ask-first.js';
import {
  areObjectsChanged,
  changedResources,
  invalidObjectTypes,
  isSameSet,
  newResources,
  objectChoices,
  savedChoice,
  type ObjectChoices,
} from './chosen-objects.js';
import {
  changedLimits,
  invalidLimitFields,
  isLimitChanged,
  limitResetAt,
  limitTexts,
  newLimits,
  type LimitField,
  type LimitTexts,
} from './credential-limits.js';
import { isApiError, type ApiError } from './index.js';
import {
  PERMISSION_ACTIONS,
  UnreadableChangeError,
  type AgentGrant,
  type AgentGrantChange,
  type ApiToken,
  type NewApiToken,
  type Permission,
  type PermissionAction,
} from './permissions-api.js';
import { requestFailure, type RequestFailure } from './request-failure.js';

export { askFirstChoices, type AskFirstChoice, type AskFirstChoices } from './ask-first.js';
export {
  chosenCounts,
  hasUnknownLimit,
  invalidObjectTypes,
  isChoiceFull,
  isClosedByChoice,
  lostChoices,
  MAX_CHOSEN_OBJECTS,
  objectChoice,
  objectTypes,
  usablePermissions,
  withObject,
  type LostChoices,
  type ObjectChoice,
  type ObjectChoices,
} from './chosen-objects.js';
export type {
  ChosenObject,
  ChosenResources,
  SelectableObject,
  SelectablePage,
  SelectableQuery,
} from './chosen-objects-api.js';
export {
  limitFields,
  MAX_DAILY_LIMIT,
  needsSpendLimit,
  nextLimitReset,
  type LimitField,
  type LimitTexts,
} from './credential-limits.js';
export {
  createPermissionsClient,
  PERMISSION_ACTIONS,
  type AgentGrant,
  type AgentGrantChange,
  type ApiToken,
  type CreatedApiToken,
  type NewApiToken,
  type Permission,
  type PermissionAction,
  type PermissionsClient,
} from './permissions-api.js';

export const DEFAULT_LIFETIME_DAYS = 90;
export const MAX_LIFETIME_DAYS = 365;
/** In characters, for the name of a token and the label of a grant. */
export const MAX_NAME_LENGTH = 100;

const TOO_LONG_NAME = new RegExp(`.{${String(MAX_NAME_LENGTH + 1)}}`, 'su');

const DAY_MS = 86_400_000;
const EXPIRES_SOON_MS = 7 * DAY_MS;
/** Keeps the longest expiry valid for a server whose clock is a little behind this device. */
const CLOCK_MARGIN_MS = 300_000;

const isRiskyAction = isOneOf(['delete', 'send', 'spend', 'fetch']);

/** One part of a form. `unknown` holds the scopes that the list of permissions does not have. */
export interface PermissionGroup {
  readonly action: PermissionAction | 'unknown';
  readonly scopes: readonly string[];
}

/**
 * Groups `known` by action, in the order of `PERMISSION_ACTIONS` and without empty groups. Pass the
 * scopes that a token or grant has as `held`: one that is not known comes last, in the group
 * `unknown`, so that a person sees it and can remove it.
 */
export function groupPermissions(
  known: readonly Permission[],
  held: readonly string[] = [],
): readonly PermissionGroup[] {
  const groups = PERMISSION_ACTIONS.map((action) => ({
    action,
    scopes: known.filter((permission) => permission.action === action).map(({ scope }) => scope),
  }));
  const knownScopes = new Set(known.map(({ scope }) => scope));
  const unknown = [...new Set(held)].filter((scope) => !knownScopes.has(scope));
  return [...groups, { action: 'unknown' as const, scopes: unknown }].filter(
    ({ scopes }) => scopes.length > 0,
  );
}

/**
 * Checks or unchecks one scope. Checking a `write` permission also checks `read` of the same
 * resource, because the server does not include it.
 */
export function withPermission(
  known: readonly Permission[],
  selected: readonly string[],
  scope: string,
  checked: boolean,
): readonly string[] {
  if (!checked) return selected.filter((each) => each !== scope);
  const isWrite = known.some((each) => each.scope === scope && each.action === 'write');
  const read = `${scope.slice(0, scope.lastIndexOf(':'))}:read`;
  const needsRead = isWrite && known.some((each) => each.scope === read);
  return [...new Set([...selected, scope, ...(needsRead ? [read] : [])])];
}

/** The scopes in `selected` but not in `before` that delete, send, spend or fetch. */
export function addedRisks(
  known: readonly Permission[],
  before: readonly string[],
  selected: readonly string[],
): readonly string[] {
  return known
    .filter(({ action, scope }) => isRiskyAction(action) && selected.includes(scope))
    .map(({ scope }) => scope)
    .filter((scope) => !before.includes(scope));
}

export interface TokenForm extends LimitTexts {
  readonly name: string;
  readonly permissions: readonly string[];
  readonly objects: ObjectChoices;
  readonly askFirst: AskFirstChoices;
  readonly expiresInDays: number;
}

/**
 * A new token as a form starts: only the `read` permissions that are on by default, for all objects,
 * for 90 days, without a daily limit and without "ask me first".
 */
export function newTokenForm(known: readonly Permission[]): TokenForm {
  return {
    name: '',
    permissions: known
      .filter(({ action, onByDefault }) => action === 'read' && onByDefault)
      .map(({ scope }) => scope),
    objects: {},
    askFirst: {},
    ...limitTexts(),
    expiresInDays: DEFAULT_LIFETIME_DAYS,
  };
}

/**
 * The body that creates the token of `form`, without the permissions that a choice of objects closes.
 * Throws for a limit or a choice that `invalidTokenFields` names.
 */
export function newToken(known: readonly Permission[], form: TokenForm): NewApiToken {
  const { name, permissions, expiresInDays } = savedChoice(known, form);
  return {
    name: name.trim(),
    permissions,
    ...newAskFirst(known, form),
    ...newResources(known, form),
    ...newLimits(form),
    expiresInDays,
  };
}

export type PermissionField =
  'name' | 'label' | 'permissions' | 'resources' | LimitField | 'expiresInDays' | 'expiresAt';

function isTooLong(name: string): boolean {
  return TOO_LONG_NAME.test(name.trim());
}

function isLifetime(days: number): boolean {
  return isSafeInteger(days) && days >= 1 && days <= MAX_LIFETIME_DAYS;
}

/**
 * The fields that keep a new token from being saved, in the order of the form. A permission that
 * spends needs a daily spending limit.
 */
export function invalidTokenFields(
  known: readonly Permission[],
  form: TokenForm,
): readonly PermissionField[] {
  const invalid: PermissionField[] = [];
  if (form.name.trim() === '' || isTooLong(form.name)) invalid.push('name');
  if (form.permissions.length === 0) invalid.push('permissions');
  if (invalidObjectTypes(known, form).length > 0) invalid.push('resources');
  invalid.push(...invalidLimitFields(known, savedChoice(known, form)));
  if (!isLifetime(form.expiresInDays)) invalid.push('expiresInDays');
  return invalid;
}

export interface GrantForm extends LimitTexts {
  readonly label: string;
  readonly permissions: readonly string[];
  readonly objects: ObjectChoices;
  readonly askFirst: AskFirstChoices;
  /** A new expiry, counted from the moment of saving. `undefined` keeps the one of the grant. */
  readonly expiresInDays: number | undefined;
}

export function grantForm(grant: AgentGrant): GrantForm {
  return {
    label: grant.label ?? '',
    permissions: grant.permissions,
    objects: objectChoices(grant),
    askFirst: {},
    ...limitTexts(grant),
    expiresInDays: undefined,
  };
}

/**
 * The body that saves `form`. What the person did not change goes back as the server sent it, and an
 * unchanged daily limit, choice of objects or "ask me first" is left out. Permissions that a choice of objects closes
 * are not saved, and neither is a choice that no permission uses. Throws for a limit or a choice that
 * `invalidGrantFields` names.
 */
export function grantChange(
  known: readonly Permission[],
  grant: AgentGrant,
  form: GrantForm,
  now: number = Date.now(),
): AgentGrantChange {
  const { permissions } = savedChoice(known, form);
  const label = form.label.trim();
  const saved = grant.label ?? '';
  const lifetime = (form.expiresInDays ?? 0) * DAY_MS;
  const longest = MAX_LIFETIME_DAYS * DAY_MS - CLOCK_MARGIN_MS;
  return {
    label: (label === saved.trim() ? saved : label) || null,
    permissions: isSameSet(grant.permissions, permissions) ? grant.permissions : permissions,
    ...changedAskFirst(known, grant, form),
    ...changedResources(known, grant, form),
    ...changedLimits(grant, form),
    expiresAt:
      form.expiresInDays === undefined
        ? grant.expiresAt
        : new Date(now + Math.min(lifetime, longest)).toISOString(),
  };
}

/** Whether saving `form` would change the grant. */
export function isGrantChanged(
  known: readonly Permission[],
  grant: AgentGrant,
  form: GrantForm,
): boolean {
  const { permissions, objects } = savedChoice(known, form);
  return (
    form.expiresInDays !== undefined ||
    form.label.trim() !== (grant.label ?? '').trim() ||
    !isSameSet(grant.permissions, permissions) ||
    areObjectsChanged(grant, objects) ||
    changedAskFirst(known, grant, form).askFirst !== undefined ||
    isLimitChanged(grant, form)
  );
}

/**
 * The fields that keep a changed grant from being saved, in the order of the form. A grant may lose
 * every permission. One that spends needs a daily spending limit.
 */
export function invalidGrantFields(
  known: readonly Permission[],
  form: GrantForm,
): readonly PermissionField[] {
  const invalid: PermissionField[] = [];
  if (isTooLong(form.label)) invalid.push('label');
  if (invalidObjectTypes(known, form).length > 0) invalid.push('resources');
  invalid.push(...invalidLimitFields(known, savedChoice(known, form)));
  if (form.expiresInDays !== undefined && !isLifetime(form.expiresInDays)) {
    invalid.push('expiresAt');
  }
  return invalid;
}

/** The label of an agent, or the host of a client ID that is a URL, or the client ID. */
export function agentName({ clientId, label }: Pick<AgentGrant, 'clientId' | 'label'>): string {
  if (label !== undefined && label.trim() !== '') return label;
  return /^https?:\/\/([^/?#]+)/iu.exec(clientId)?.[1] ?? clientId;
}

export type CredentialState = 'active' | 'expires_soon' | 'expired' | 'revoked';

/** Where a token or grant stands at `now`. `expires_soon` starts 7 days before the expiry. */
export function credentialState(
  credential: Pick<ApiToken, 'active' | 'expiresAt' | 'revokedAt'>,
  now: number = Date.now(),
): CredentialState {
  if (credential.revokedAt !== undefined) return 'revoked';
  const left = Date.parse(credential.expiresAt) - now;
  if (!credential.active || left <= 0) return 'expired';
  return left <= EXPIRES_SOON_MS ? 'expires_soon' : 'active';
}

/**
 * Why a call failed, for a translated text.
 *
 * - `not_found`: revoked, replaced or expired in the meantime. Load the list again.
 * - `no_answer`: the server may have done it, or it did and its answer was unreadable. Load the list again before another try.
 * - `unavailable`: the server did not do it. `retryAt` is in epoch milliseconds, if known.
 * - `not_allowed`: the session may not manage permissions.
 * - `daily_limit_reached`: the token or grant used up a limit of the day. `resetAt` is in epoch
 *   milliseconds. A session has no such limit.
 * - `operation_id_reused`: another spend had the operation ID. Start the operation again.
 */
export type PermissionFailure =
  | { readonly code: 'invalid_fields'; readonly fields: readonly PermissionField[] }
  | { readonly code: 'unknown_permission'; readonly permissions: readonly string[] }
  | { readonly code: 'token_limit_reached'; readonly limit: number | undefined }
  | { readonly code: 'daily_limit_reached'; readonly resetAt: number }
  | { readonly code: 'not_found' | 'operation_id_reused' }
  | RequestFailure;

const FIELDS: readonly PermissionField[] = [
  'name',
  'label',
  'permissions',
  'resources',
  'writeLimitPerDay',
  'spendLimitPerDay',
  'expiresInDays',
  'expiresAt',
];

function apiFailure({ code, details }: ApiError): PermissionFailure | undefined {
  switch (code) {
    case 'validation_failed':
      return { code: 'invalid_fields', fields: FIELDS.filter((field) => field in details) };
    case 'invalid_resources':
      return { code: 'invalid_fields', fields: ['resources'] };
    case 'unknown_permission': {
      const permissions = details['permissions'];
      return { code, permissions: isStringArray(permissions) ? permissions : [] };
    }
    case 'api_token_limit_reached': {
      const limit = details['limit'];
      return { code: 'token_limit_reached', limit: isSafeInteger(limit) ? limit : undefined };
    }
    case 'grant_limit_reached':
      return { code: 'daily_limit_reached', resetAt: limitResetAt(details) };
    case 'operation_id_reused':
      return { code };
    case 'api_token_not_found':
    case 'agent_grant_not_found':
      return { code: 'not_found' };
    default:
      return undefined;
  }
}

/** Sorts the error of a `PermissionsClient` call. Never show `error.message` to a person. */
export function permissionFailure(error: unknown): PermissionFailure {
  if (error instanceof UnreadableChangeError) return { code: 'no_answer' };
  return (isApiError(error) ? apiFailure(error) : undefined) ?? requestFailure(error);
}
