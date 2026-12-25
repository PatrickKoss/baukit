import { createPermissionsClient } from '@baukit/api-runtime/permissions';

import { apiFetch } from '../api';

export const permissionsClient = createPermissionsClient(apiFetch);
