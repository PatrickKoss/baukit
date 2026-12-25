import * as Crypto from 'expo-crypto';
import { createApiRuntime, type FetchImplementation } from '@baukit/api-runtime';
import {
  createProfileErasureClient,
  ProfileErasureKeyCleanupError,
  type ProfileErasureClient,
} from '@baukit/api-runtime/erasure';
import { createAccountSession } from '@baukit/auth-native/account';
import { eraseProductProfile } from '@baukit/data-contracts';

import { apiCooldown } from './api';
import { apiBaseUrl } from './api-base-url';
import { apiAvailability, trackApiAvailability } from './api-availability';
import { authClient } from './auth';
import { profileErasureMarker } from './erasure-marker';
import { erasureRequestKey } from './erasure-request';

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

/** Rejects when `subject` is no longer signed in, so the request never carries another account's token. */
export async function createDeleteProfileClient({
  subject,
  profileId,
}: {
  readonly subject: string;
  readonly profileId: string;
}): Promise<ProfileErasureClient> {
  const token = await createAccountSession(authClient, subject).accessToken();
  const runtime = createApiRuntime({
    baseUrl: apiBaseUrl,
    environment: __DEV__ ? 'development' : 'production',
    tokenProvider: () => Promise.resolve(token ?? null),
    retry: false,
    cooldown: apiCooldown,
  });
  return createProfileErasureClient({
    fetch: trackCooldown(runtime.fetch, new URL(runtime.baseUrl).origin),
    account: profileId,
    storage: erasureRequestKey(profileId),
    keyFactory: () => Crypto.randomUUID(),
  });
}

export function deleteProfile(options: {
  /** The confirmed profile. A crash after the server erase and the end of the session wipe its local data. */
  readonly profileId: string;
  readonly subject: string;
  readonly client: ProfileErasureClient;
  /** Also deletes the preferences of the profile, so it runs once the app no longer writes them. */
  readonly eraseLocalPartition: () => Promise<void>;
  readonly resetPreferenceIdentity: () => Promise<void>;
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
      const results = [
        ...(await Promise.allSettled([options.resetPreferenceIdentity()])),
        ...(await Promise.allSettled([options.eraseLocalPartition()])),
      ];
      const failures = results.flatMap((result) =>
        result.status === 'rejected' ? [result.reason as unknown] : [],
      );
      if (keyCleanupError !== undefined) failures.push(keyCleanupError);
      if (failures.length > 0) throw new AggregateError(failures, 'Local profile erasure failed.');
    },
    signOut: () =>
      createAccountSession(authClient, options.subject).clearSession({
        reason: 'profile_erased',
        erased: { profileId: options.profileId },
      }),
  });
}
