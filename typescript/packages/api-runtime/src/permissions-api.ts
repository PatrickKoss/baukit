import {
  isBoolean,
  isNonEmptyString,
  isOneOf,
  isRecord,
  isSafeInteger,
  isString,
  isStringArray,
  nullable,
} from '@baukit/type-guards';

import { isMissingOr, isTime, parsedAnswer } from './answer.js';
import {
  createSelectableObjectsClient,
  isChosenResources,
  type ChosenResources,
  type SelectableObjectsClient,
} from './chosen-objects-api.js';
import { isApiError, type ApiRequestInit, type FetchImplementation } from './index.js';

/** What a permission allows. `send`, `spend` and `fetch` reach outside the account. */
export const PERMISSION_ACTIONS = ['read', 'write', 'delete', 'send', 'spend', 'fetch'] as const;

export type PermissionAction = (typeof PERMISSION_ACTIONS)[number];

export interface Permission {
  /** `<resource>:<action>`, such as `items:read`. */
  readonly scope: string;
  readonly action: PermissionAction;
  readonly onByDefault: boolean;
  /** The type of object that can limit this permission, such as `item`. Missing when nothing can. */
  readonly within?: string;
  /** The user can choose to approve each use. Missing when they cannot, or the server is older. */
  readonly askable?: boolean;
}

interface Credential {
  readonly id: string;
  /** Can hold a scope that the list of permissions no longer has. */
  readonly permissions: readonly string[];
  /** The permissions whose every use needs the approval of the user. Missing from an older server. */
  readonly askFirst?: readonly string[];
  /** Most writes on one day in UTC. Missing without a limit. */
  readonly writeLimitPerDay?: number;
  /** Most units to spend on one day in UTC. Missing without a limit. */
  readonly spendLimitPerDay?: number;
  /** The only objects it reaches. Missing or `null` when it reaches all. */
  readonly resources?: ChosenResources | null;
  readonly createdAt: string;
  readonly expiresAt: string;
  readonly lastUsedAt?: string;
  readonly revokedAt?: string;
  readonly active: boolean;
}

export interface ApiToken extends Credential {
  readonly name: string;
  readonly displayPrefix: string;
}

/** `token` is the secret. No other answer holds it, so show it once and never store it. */
export interface CreatedApiToken extends ApiToken {
  readonly token: string;
}

/** A connected assistant and what it may do. */
export interface AgentGrant extends Credential {
  readonly clientId: string;
  readonly label?: string;
}

export interface NewApiToken {
  readonly name: string;
  readonly permissions: readonly string[];
  /** The permissions whose every use needs the approval of the user. */
  readonly askFirst?: readonly string[];
  /** Most writes on one day in UTC. Without it there is no limit. */
  readonly writeLimitPerDay?: number;
  /** Most units to spend on one day in UTC. Without it there is no limit. */
  readonly spendLimitPerDay?: number;
  /** The only objects it reaches. Without it, all. */
  readonly resources?: ChosenResources;
  readonly expiresInDays: number;
}

/** Replaces the label, the permissions and the expiry of a grant. `label: null` removes the label. */
export interface AgentGrantChange {
  readonly label: string | null;
  readonly permissions: readonly string[];
  /** Without it the choice stays, and an added permission that can ask starts with the question. */
  readonly askFirst?: readonly string[];
  /** Without it the limit stays, and `null` removes it. */
  readonly writeLimitPerDay?: number | null;
  /** Without it the limit stays, and `null` removes it. */
  readonly spendLimitPerDay?: number | null;
  /** Without it the choice of objects stays, and `null` opens the grant to all. */
  readonly resources?: ChosenResources | null;
  readonly expiresAt: string;
}

/**
 * The lists take `passNetworkHold`. Each change counts as a press: it goes out although network failures
 * hold the origin, so call it only for a person who pressed a button.
 */
export interface PermissionsClient extends SelectableObjectsClient {
  readonly permissions: (init?: ApiRequestInit) => Promise<readonly Permission[]>;
  readonly apiTokens: (init?: ApiRequestInit) => Promise<readonly ApiToken[]>;
  /**
   * Has no idempotency key. After the failure `no_answer` the token may exist, and a second call creates
   * another one, so load the list first.
   */
  readonly createApiToken: (token: NewApiToken) => Promise<CreatedApiToken>;
  /** Also resolves when the token was revoked before. */
  readonly revokeApiToken: (id: string) => Promise<void>;
  readonly agentGrants: (init?: ApiRequestInit) => Promise<readonly AgentGrant[]>;
  readonly changeAgentGrant: (id: string, change: AgentGrantChange) => Promise<AgentGrant>;
  /** Also resolves when the grant was revoked before. */
  readonly revokeAgentGrant: (id: string) => Promise<void>;
  /**
   * Connects a revoked or expired agent again, with the default permissions and a new ID. A second call
   * with the old ID fails with `agent_grant_not_found`.
   */
  readonly reconnectAgentGrant: (id: string) => Promise<AgentGrant>;
}

const isAction = isOneOf(PERMISSION_ACTIONS);

function isPermission(value: unknown): value is Permission {
  return (
    isRecord(value) &&
    isNonEmptyString(value['scope']) &&
    isAction(value['action']) &&
    isBoolean(value['onByDefault']) &&
    isMissingOr(isNonEmptyString, value['within']) &&
    isMissingOr(isBoolean, value['askable'])
  );
}

function isPermissionList(
  value: unknown,
): value is { readonly permissions: readonly Permission[] } {
  return (
    isRecord(value) &&
    Array.isArray(value['permissions']) &&
    value['permissions'].every(isPermission)
  );
}

const isResources = nullable(isChosenResources);
const isDailyLimit = (value: unknown): value is number => isSafeInteger(value) && value > 0;

function isCredential(value: unknown): value is Credential & Record<string, unknown> {
  return (
    isRecord(value) &&
    isNonEmptyString(value['id']) &&
    isStringArray(value['permissions']) &&
    isMissingOr(isStringArray, value['askFirst']) &&
    isMissingOr(isDailyLimit, value['writeLimitPerDay']) &&
    isMissingOr(isDailyLimit, value['spendLimitPerDay']) &&
    isMissingOr(isResources, value['resources']) &&
    isTime(value['createdAt']) &&
    isTime(value['expiresAt']) &&
    isMissingOr(isTime, value['lastUsedAt']) &&
    isMissingOr(isTime, value['revokedAt']) &&
    isBoolean(value['active'])
  );
}

function isApiToken(value: unknown): value is ApiToken {
  return isCredential(value) && isString(value['name']) && isString(value['displayPrefix']);
}

function isCreatedApiToken(value: unknown): value is CreatedApiToken {
  return isApiToken(value) && 'token' in value && isNonEmptyString(value.token);
}

function isAgentGrant(value: unknown): value is AgentGrant {
  return (
    isCredential(value) &&
    isNonEmptyString(value['clientId']) &&
    isMissingOr(isString, value['label'])
  );
}

function isListOf<T>(guard: (value: unknown) => value is T) {
  return (value: unknown): value is readonly T[] => Array.isArray(value) && value.every(guard);
}

function parsed<T>(answer: Promise<Response>, guard: (value: unknown) => value is T): Promise<T> {
  return parsedAnswer(answer, guard, 'permissions');
}

/** The server accepted a change, but its answer is cut off or invalid. Holds no part of the answer. */
export class UnreadableChangeError extends TypeError {
  constructor() {
    super('The API accepted a permissions change, but its answer is unreadable.');
    this.name = 'UnreadableChangeError';
  }
}

/** The checked body of an accepted change, or an `UnreadableChangeError`. */
export async function parsedChange<T>(
  answer: Promise<Response>,
  guard: (value: unknown) => value is T,
): Promise<T> {
  const response = await answer;
  try {
    return await parsed(Promise.resolve(response), guard);
  } catch {
    throw new UnreadableChangeError();
  }
}

/** The options of a call that a person pressed a button for. */
export function press(method: string): ApiRequestInit {
  return { method, passNetworkHold: true };
}

function json(method: string, body: unknown): ApiRequestInit {
  return {
    ...press(method),
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(body),
  };
}

async function revoke(answer: Promise<Response>, notFound: string): Promise<void> {
  try {
    await answer;
  } catch (error) {
    if (!isApiError(error, notFound)) throw error;
  }
}

/**
 * Reads and changes the API tokens and connected agents of the signed-in account. Pass the `fetch`
 * of a runtime with `sessionSubject`, so that no request goes out with the token of another account.
 */
export function createPermissionsClient(fetch: FetchImplementation): PermissionsClient {
  const token = (id: string): string => `/api-tokens/${encodeURIComponent(id)}`;
  const grant = (id: string): string => `/agent-grants/${encodeURIComponent(id)}`;
  return {
    ...createSelectableObjectsClient(fetch),
    permissions: async (init) =>
      (await parsed(fetch('/permissions', init), isPermissionList)).permissions,
    apiTokens: (init) => parsed(fetch('/api-tokens', init), isListOf(isApiToken)),
    createApiToken: (body) =>
      parsedChange(fetch('/api-tokens', json('POST', body)), isCreatedApiToken),
    revokeApiToken: (id) => revoke(fetch(token(id), press('DELETE')), 'api_token_not_found'),
    agentGrants: (init) => parsed(fetch('/agent-grants', init), isListOf(isAgentGrant)),
    changeAgentGrant: (id, change) =>
      parsedChange(fetch(grant(id), json('PATCH', change)), isAgentGrant),
    revokeAgentGrant: (id) => revoke(fetch(grant(id), press('DELETE')), 'agent_grant_not_found'),
    reconnectAgentGrant: (id) =>
      parsedChange(fetch(`${grant(id)}/reconnect`, press('POST')), isAgentGrant),
  };
}
