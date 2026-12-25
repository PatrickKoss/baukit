import { createApiRuntime, type FetchImplementation } from '@baukit/api-runtime';
import {
  createProfileErasureClient,
  ProfileErasureKeyCleanupError,
  type ProfileErasureClient,
} from '@baukit/api-runtime/erasure';
import { eraseProductProfile } from '@baukit/data-contracts';

import { apiCooldown } from './api';
import { apiAvailability, trackApiAvailability } from './api-availability';
import { authClient } from './auth';
import { profileErasureMarker } from './erasure-marker';
import { erasureRequestKey } from './erasure-request';
import { runtimeConfig } from './runtime-config';

/** Opens the outage banner as soon as a `503` of this runtime holds back the whole API. */
function trackCooldown(fetch: FetchImplementation, origin: string): FetchImplementation {
  const tracked = trackApiAvailability(fetch, apiAvailability);
  return async (input, init) => {
    try {
      return await tracked(input, init);
    } catch (cause) {
      const retryAt = apiCooldown.blockedUntil(origin);
      if (retryAt !== null) apiAvailability.markUnavailable(retryAt);
      throw cause;
    }
  };
}

export async function createDeleteProfileClient(profileId: string): Promise<ProfileErasureClient> {
  const token = await authClient.accessToken();
  const runtime = createApiRuntime({
    baseUrl: runtimeConfig().apiUrl,
    environment: import.meta.env.MODE,
    tokenProvider: () => Promise.resolve(token ?? null),
    retry: false,
    cooldown: apiCooldown,
  });
  return createProfileErasureClient({
    fetch: trackCooldown(runtime.fetch, new URL(runtime.baseUrl).origin),
    account: profileId,
    storage: erasureRequestKey(profileId),
  });
}

export function deleteProfile(options: {
  /** The confirmed profile. A crash after the server erase and the end of the session wipe its local data. */
  readonly profileId: string;
  readonly client: ProfileErasureClient;
  readonly eraseLocalPartition: () => Promise<void>;
  readonly onSignedOut: () => void;
}): ReturnType<typeof eraseProductProfile> {
  let keyCleanupError: ProfileErasureKeyCleanupError | undefined;
  return eraseProductProfile({
    erasureMarker: { subject: options.profileId, store: profileErasureMarker },
    eraseServerProfile: async () => {
      try {
        return await options.client.erase();
      } catch (cause) {
        if (!(cause instanceof ProfileErasureKeyCleanupError)) throw cause;
        keyCleanupError = cause;
        return cause.receipt;
      }
    },
    eraseLocalPartition: async () => {
      await options.eraseLocalPartition();
      if (keyCleanupError !== undefined) throw keyCleanupError;
    },
    signOut: () => {
      authClient.clearSession({
        reason: 'profile_erased',
        erased: { profileId: options.profileId },
      });
      options.onSignedOut();
      return Promise.resolve();
    },
  });
}
