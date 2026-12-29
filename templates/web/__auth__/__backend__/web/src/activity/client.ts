import type { ApiRequestInit } from '@baukit/api-runtime';
import {
  activityCredentials,
  createActivityArchiveClient,
  createActivityClient,
  type ActivityCredential,
} from '@baukit/api-runtime/activity';

import { apiFetch } from '../api';
import { permissionsClient } from '../permissions/client';

export const activityClient = createActivityClient(apiFetch);
export const archiveClient = createActivityArchiveClient(apiFetch);

export async function loadActivityCredentials(
  init: ApiRequestInit,
): Promise<readonly ActivityCredential[]> {
  const [tokens, agents] = await Promise.all([
    permissionsClient.apiTokens(init),
    permissionsClient.agentGrants(init),
  ]);
  return activityCredentials(tokens, agents);
}
