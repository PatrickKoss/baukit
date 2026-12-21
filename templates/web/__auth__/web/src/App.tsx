import { useEffect, useRef, type ReactElement } from 'react';
import { queryOptions, useQuery, useQueryClient, type UseQueryResult } from '@tanstack/react-query';
import { useAriaHiddenInert } from '@baukit/a11y-core/web';

import { AccessibleDialogExample } from './accessible-dialog';
import { NavigationShell } from './navigation-shell';
import { listItems, type Item } from './api';
import { useItemsViewedEvent, useLocationSearch } from './app-hooks';
import { ConsentPanel, ItemDetail, ItemList, ItemsFailure } from './app-panels';
import { useConsent } from './consent';
import { ConsentNoticeText } from './consent-notice';
import { useAuthSession, type AuthSession } from './auth-session';
import { IdentityPanel, SessionUnavailable, SignInError } from './identity-panel';
import {
  DELETE_PROFILE_HREF,
  DELETE_PROFILE_PAGE,
  rememberSignInReturn,
  takeSignInReturn,
} from './account-deletion-link';
import { DeleteProfileRoute } from './delete-profile-route';
import { useLanguage } from './localization/language';
import { profileMenu } from './profile-menu';
import { settingsCopy } from './settings/copy';
import { SETTINGS_PAGE } from './settings/page';
import { SettingsPage } from './settings/settings-page';

import { PRODUCT_NAME } from './product';

function ItemsPanel({
  session,
  items,
}: {
  readonly session: AuthSession;
  readonly items: UseQueryResult<readonly Item[]>;
}): ReactElement {
  const { partition } = session;
  return (
    <section className="panel" aria-labelledby="items-title">
      <h2 id="items-title">Items</h2>
      {session.localData.state.status === 'initializing' ? (
        <p className="muted" role="status">
          Preparing local account data…
        </p>
      ) : null}
      {partition !== undefined && items.isPending ? <p className="muted">Loading items…</p> : null}
      <ItemsFailure error={items.error} onRetry={items.refetch} />
      {!session.authenticated && !session.finishingSignIn ? (
        <p className="muted">Sign in to open your local data partition.</p>
      ) : null}
      {partition !== undefined && items.data?.length === 0 ? (
        <p className="muted">No items yet.</p>
      ) : null}
      <ItemList items={items.data} />
    </section>
  );
}

function statusText(
  copy: { readonly signingOut: string; readonly finishingSignIn: string },
  session: AuthSession,
): string {
  if (session.signingOut) return copy.signingOut;
  return session.finishingSignIn ? copy.finishingSignIn : '';
}

/** Some screen readers skip the text that a live region already has when it appears. */
function StatusRegion({ text }: { readonly text: string }): ReactElement {
  const region = useRef<HTMLParagraphElement>(null);
  useEffect(() => {
    region.current?.replaceChildren(text);
  }, [text]);
  return <p ref={region} className="muted" role="status" />;
}

function AccountNavigation({
  session,
  onLocationChange,
}: {
  readonly session: AuthSession;
  readonly onLocationChange: () => void;
}): ReactElement {
  const copy = settingsCopy[useLanguage()];
  return (
    <>
      <NavigationShell onLocationChange={onLocationChange} profile={profileMenu(copy, session)} />
      <StatusRegion text={statusText(copy, session)} />
    </>
  );
}

const browserSessionStorage = (): Storage => window.sessionStorage;

function useSignInReturn(authenticated: boolean, refreshSearch: () => void): void {
  useEffect(() => {
    if (!authenticated) return;
    const route = takeSignInReturn(browserSessionStorage);
    if (route === null) return;
    window.history.replaceState(null, '', route);
    refreshSearch();
  }, [authenticated, refreshSearch]);
}

const itemsQuery = (subject: string | undefined, shown: boolean) =>
  queryOptions({
    queryKey: ['items', subject],
    queryFn: () => listItems(),
    enabled: shown && subject !== undefined,
  });

export function App(): ReactElement {
  useAriaHiddenInert();
  const session = useAuthSession(useQueryClient());
  const { partition, user } = session;
  const analyticsSetting = useConsent(session.authenticated, user?.id, session.sessionUnavailable);
  const { consent, notice, loading, choose, refresh } = analyticsSetting;
  const [search, refreshSearch] = useLocationSearch();
  const searchParams = new URLSearchParams(search);
  const settingsOpen = searchParams.get('page') === SETTINGS_PAGE;
  const items = useQuery(itemsQuery(partition?.subject, !settingsOpen));
  useSignInReturn(session.authenticated, refreshSearch);
  useItemsViewedEvent(items.data, consent);

  if (settingsOpen) {
    return (
      <main className="shell">
        <AccountNavigation session={session} onLocationChange={refreshSearch} />
        <SignInError message={session.authError} />
        <SessionUnavailable session={session} />
        <SettingsPage analytics={analyticsSetting} />
      </main>
    );
  }

  return (
    <main className="shell">
      <AccountNavigation session={session} onLocationChange={refreshSearch} />
      <p className="eyebrow">BAUKIT WEB</p>
      <h1>{PRODUCT_NAME}</h1>
      {session.authenticated || session.finishingSignIn ? null : (
        <p className="lede">Sign in to open your account.</p>
      )}

      {searchParams.get('page') === DELETE_PROFILE_PAGE ? (
        <DeleteProfileRoute
          signedIn={session.authenticated}
          onSignIn={() => {
            rememberSignInReturn(browserSessionStorage, DELETE_PROFILE_HREF);
            void session.signIn();
          }}
          subject={user?.subject}
          profileId={user?.id}
          ready={partition !== undefined}
          eraseLocalPartition={() => session.localData.erase(user?.id ?? '')}
          onSignedOut={session.markSignedOut}
        />
      ) : null}

      {partition === undefined ? null : (
        <ItemDetail detailId={searchParams.get('item')} items={items} />
      )}
      <IdentityPanel session={session} />
      <ItemsPanel session={session} items={items} />
      <AccessibleDialogExample />

      <ConsentPanel
        onChoose={choose}
        notice={<ConsentNoticeText notice={notice} onRetry={refresh} />}
      >
        {loading
          ? 'Loading your choice…'
          : `Consent is ${consent}. No events leave the app by default.`}
      </ConsentPanel>
    </main>
  );
}
