import { useCallback, useRef, type ReactElement } from 'react';
import { Stack, useRouter } from 'expo-router';
import { useTranslation } from 'react-i18next';
import type {
  ProfileErasureClient,
  ProfileErasurePollingOptions,
} from '@baukit/api-runtime/erasure';

import { useAppPreferences } from '../src/app-shell';
import { useAuth } from '../src/auth';
import { createDeleteProfileClient, deleteProfile } from '../src/delete-profile';
import { DeleteProfileScreen } from '../src/delete-profile-screen';
import { useLinksAfterDeletion } from '../src/link-during-deletion';
import { useAuthenticatedLocalData } from '../src/local-data';

export default function DeleteProfileRoute(): ReactElement {
  const { t } = useTranslation('home');
  const headerOptions = { title: t('erasure.title') };
  const auth = useAuth();
  const router = useRouter();
  const localData = useAuthenticatedLocalData();
  const { resetPreferenceIdentity } = useAppPreferences();
  const keepOpenDuring = useLinksAfterDeletion(auth.subject);
  const client = useRef<ProfileErasureClient | null>(null);
  const poll = useCallback((operationId: string, options: ProfileErasurePollingOptions) => {
    if (client.current === null) return Promise.reject(new Error('No deletion request to check.'));
    return client.current.poll(operationId, options);
  }, []);
  return (
    <>
      <Stack.Screen options={headerOptions} />
      <DeleteProfileScreen
        {...(auth.ready && auth.subject === undefined
          ? {
              onSignIn: () => {
                router.replace({ pathname: '/sign-in', params: { returnTo: '/delete-profile' } });
              },
            }
          : {})}
        available={auth.subject !== undefined && localData.state.status === 'ready'}
        erase={() =>
          keepOpenDuring(async () => {
            if (auth.subject === undefined || localData.state.status !== 'ready') {
              throw new Error('No confirmed local profile.');
            }
            const profileId = localData.state.partition.subject;
            client.current = await createDeleteProfileClient({ subject: auth.subject, profileId });
            return deleteProfile({
              subject: auth.subject,
              profileId,
              client: client.current,
              eraseLocalPartition: () => localData.erase(profileId),
              resetPreferenceIdentity,
            });
          })
        }
        poll={poll}
      />
    </>
  );
}
