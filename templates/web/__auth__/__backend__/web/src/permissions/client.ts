import { createPendingActionsClient } from '@baukit/api-runtime/pending-actions';
import { createPermissionsClient } from '@baukit/api-runtime/permissions';

import { apiFetch } from '../api';

export const permissionsClient = createPermissionsClient(apiFetch);
export const pendingActionsClient = createPendingActionsClient(apiFetch);
