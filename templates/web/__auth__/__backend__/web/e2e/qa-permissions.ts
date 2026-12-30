import type { paths } from '../../generated/openapi';
import type { QaApiStub, QaOverlay, QaProtectedRoute, QaRoute } from './qa.config';

type Method = 'GET' | 'POST' | 'PUT' | 'PATCH' | 'DELETE';
type PathKey = keyof paths;
type Operation<M extends Method, P extends PathKey> =
  Lowercase<M> extends keyof paths[P] ? NonNullable<paths[P][Lowercase<M>]> : never;
type JsonBody<Response> = Response extends { content: { 'application/json': infer Body } }
  ? Body
  : never;
type SuccessStatus<Responses> = Extract<keyof Responses, 200 | 201 | 202 | 204>;
type SuccessResponse<Responses, S extends SuccessStatus<Responses>> = S extends keyof Responses
  ? [JsonBody<Responses[S]>] extends [never]
    ? { readonly status: S; readonly body?: undefined }
    : { readonly status: S; readonly body: JsonBody<Responses[S]> }
  : never;
type SuccessAnswer<M extends Method, P extends PathKey> =
  Operation<M, P> extends { responses: infer Responses }
    ? SuccessStatus<Responses> extends infer S
      ? S extends SuccessStatus<Responses>
        ? SuccessResponse<Responses, S>
        : never
      : never
    : never;
type SuccessBody<M extends Method, P extends PathKey> =
  SuccessAnswer<M, P> extends { readonly body: infer Body } ? Body : never;

function apiStub<M extends Method, P extends PathKey>(
  _method: M,
  _path: P,
  url: string,
  answer: SuccessAnswer<M, P>,
): QaApiStub {
  const resolved: { readonly status: number; readonly body?: unknown } = answer;
  return { url, status: resolved.status, body: resolved.body ?? {} };
}

const DAY_MS = 86_400_000;
const daysFromNow = (days: number): string => new Date(Date.now() + days * DAY_MS).toISOString();

/** `*://*` matches only the API, because the page has the address `/settings/permissions`. */
const PERMISSION_LIST_URL = '*://*/permissions';
export const AGENT_GRANTS_URL = '*://*/agent-grants';
export const API_TOKENS_URL = '*://*/api-tokens';
export const PENDING_ACTIONS_URL = '*://*/pending-actions';

export const ACTIVE_AGENT = {
  id: '7a1f0c52-3c64-4b6b-9d0e-2f8f5f3b1a01',
  clientId: 'https://assistant.example/client.json',
  label: 'Owner assistant',
  permissions: ['items:read', 'reports:read'],
  askFirst: [] as string[],
  createdAt: daysFromNow(-20),
  expiresAt: daysFromNow(70),
  lastUsedAt: daysFromNow(-1),
  active: true,
};

const REVOKED_AGENT = {
  id: '7a1f0c52-3c64-4b6b-9d0e-2f8f5f3b1a02',
  clientId: 'https://helper.example/client.json',
  permissions: ['items:read'],
  askFirst: [] as string[],
  createdAt: daysFromNow(-60),
  expiresAt: daysFromNow(30),
  revokedAt: daysFromNow(-10),
  active: false,
};

export const ACTIVE_TOKEN = {
  id: '7a1f0c52-3c64-4b6b-9d0e-2f8f5f3b1b01',
  name: 'Owner script',
  displayPrefix: 'pat_4fQ2',
  permissions: ['items:read', 'items:write'],
  askFirst: [] as string[],
  createdAt: daysFromNow(-85),
  expiresAt: daysFromNow(5),
  active: true,
};

export const OPEN_QUESTION = {
  id: '7a1f0c52-3c64-4b6b-9d0e-2f8f5f3b1c01',
  kind: 'item.delete',
  permissions: ['items:delete'],
  via: 'oauth_client',
  viaId: ACTIVE_AGENT.id,
  state: 'pending' as const,
  createdAt: daysFromNow(0),
  expiresAt: daysFromNow(1),
  target: { id: '7a1f0c52-3c64-4b6b-9d0e-2f8f5f3b1d01', name: 'Old notes' },
};

const PERMISSION_LIST = {
  version: 1,
  permissions: [
    { scope: 'items:delete', action: 'delete', onByDefault: false, askable: true },
    { scope: 'items:read', action: 'read', onByDefault: true },
    { scope: 'items:write', action: 'write', onByDefault: false },
  ],
};

function permissionStubs(agents: SuccessBody<'GET', '/agent-grants'>): readonly QaApiStub[] {
  return [
    apiStub('GET', '/permissions', PERMISSION_LIST_URL, { status: 200, body: PERMISSION_LIST }),
    apiStub('GET', '/agent-grants', AGENT_GRANTS_URL, { status: 200, body: agents }),
    apiStub('GET', '/api-tokens', API_TOKENS_URL, { status: 200, body: [ACTIVE_TOKEN] }),
    apiStub('GET', '/pending-actions', PENDING_ACTIONS_URL, {
      status: 200,
      body: [OPEN_QUESTION],
    }),
    apiStub('POST', '/pending-actions/{id}/approve', `${PENDING_ACTIONS_URL}/*/approve`, {
      status: 200,
      body: { ...OPEN_QUESTION, state: 'done' },
    }),
    apiStub('POST', '/pending-actions/{id}/reject', `${PENDING_ACTIONS_URL}/*/reject`, {
      status: 200,
      body: { ...OPEN_QUESTION, state: 'rejected' },
    }),
    apiStub('PATCH', '/agent-grants/{id}', `${AGENT_GRANTS_URL}/*`, {
      status: 200,
      body: ACTIVE_AGENT,
    }),
    apiStub('POST', '/agent-grants/{id}/reconnect', `${AGENT_GRANTS_URL}/*/reconnect`, {
      status: 200,
      body: ACTIVE_AGENT,
    }),
    apiStub('DELETE', '/api-tokens/{id}', `${API_TOKENS_URL}/*`, { status: 204 }),
  ];
}

export const PERMISSION_API_STUBS = permissionStubs([ACTIVE_AGENT, REVOKED_AGENT]);

/** The page of an account whose only assistant has this name. */
export function assistantStubs(label: string): readonly QaApiStub[] {
  return permissionStubs([{ ...ACTIVE_AGENT, label }]);
}

export const PERMISSION_ROUTE: QaRoute = {
  name: 'permissions',
  path: '/settings/permissions',
  heading: 'Assistants and API tokens',
  focusRingControl: 'New token',
  screenSelector: '.shell',
  checkGeometry: false,
  authenticated: true,
  silentCalls: [
    {
      path: '/me/consents',
      reason: 'The page shows no analytics choice. The settings page reports this failure.',
    },
  ],
};

export const PERMISSION_OVERLAYS: readonly QaOverlay[] = [
  {
    name: 'approve-question',
    path: '/settings/permissions',
    trigger: 'Approve: Delete an item, "Old notes"',
    dialog: 'Approve this?',
    initialFocus: 'Cancel',
    dismiss: 'Cancel',
    authenticated: true,
  },
  {
    name: 'change-assistant',
    path: '/settings/permissions',
    trigger: 'Change: Owner assistant',
    dialog: 'Change Owner assistant',
    initialFocus: 'Your name for this assistant',
    dismiss: 'Cancel',
    authenticated: true,
  },
  {
    name: 'revoke-assistant',
    path: '/settings/permissions',
    trigger: 'Revoke: Owner assistant',
    dialog: 'Revoke access of Owner assistant?',
    initialFocus: 'Cancel',
    dismiss: 'Cancel',
    authenticated: true,
  },
  {
    name: 'new-token',
    path: '/settings/permissions',
    trigger: 'New token',
    dialog: 'Create an API token',
    initialFocus: 'Token name',
    dismiss: 'Cancel',
    authenticated: true,
  },
];

export const PROTECTED_PERMISSIONS: QaProtectedRoute = {
  name: 'permissions',
  path: '/settings/permissions',
  api: AGENT_GRANTS_URL,
  expiredMessage: 'Sign in to see your assistants and API tokens.',
  privateText: 'Owner assistant',
  authenticated: true,
};
