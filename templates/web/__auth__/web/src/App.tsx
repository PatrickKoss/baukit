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
import { DELETE_PROFILE_HREF, DELETE_PROFILE_PAGE } from './account-deletion-link';
import { DeleteProfileRoute } from './delete-profile-route';
import { useCatalog } from './localization/catalog';
import { useLanguage } from './localization/language';
{% if context.backend %}import { PermissionsPage } from './permissions/permissions-page';
{% endif %}import { usePressedLoad } from './pressed-load';
import { profileMenu } from './profile-menu';
import { settingsCopy } from './settings/copy';
import { SETTINGS_PAGE } from './settings/page';
import { SettingsPage, type AnalyticsSetting } from './settings/settings-page';
import { SignInRefusalNotice } from './sign-in-choice';
import { useSignInReturn } from './sign-in-return';

import { PRODUCT_NAME } from './product';

function ItemsPanel({
  session,
  items,
  onRetry,
}: {
  readonly session: AuthSession;
  readonly items: UseQueryResult<readonly Item[]>;
  readonly onRetry: () => Promise<void>;
}): ReactElement {
  const { partition } = session;
  const copy = useCatalog().home;
  return (
    <section className="panel" aria-labelledby="items-title">
      <h2 id="items-title">{copy.itemsTitle}</h2>
      {session.localData.state.status === 'initializing' ? (
        <p className="muted" role="status">
          {copy.localDataOpening}
        </p>
      ) : null}
      {partition !== undefined && items.isPending ? (
        <p className="muted">{copy.loadingItems}</p>
      ) : null}
      <ItemsFailure error={items.error} onRetry={onRetry} />
      {!session.authenticated && !session.finishingSignIn ? (
        <p className="muted">{copy.signInForItems}</p>
      ) : null}
      {partition !== undefined && items.data?.length === 0 ? (
        <p className="muted">{copy.emptyItems}</p>
      ) : null}
      <ItemList items={items.data} />
    </section>
  );
}

function statusText(
  copy: Record<'signingOut' | 'finishingSignIn' | 'openingRegistration', string>,
  session: AuthSession,
): string {
  if (session.signingOut) return copy.signingOut;
  if (session.openingRegistration) return copy.openingRegistration;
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

function ConsentText({
  consent,
  loading,
}: Pick<AnalyticsSetting, 'consent' | 'loading'>): ReactElement {
  const settings = settingsCopy[useLanguage()];
  const { current, state, noEvents } = useCatalog().consent;
  return (
    <>
      {loading === true ? settings.analytics.loading : `${current} ${state[consent]}. ${noEvents}`}
    </>
  );
}

function useItems(subject: string | undefined, shown: boolean) {
  const { queryFn, press } = usePressedLoad(listItems);
  const items = useQuery(
    queryOptions({
      queryKey: ['items', subject],
      queryFn,
      enabled: shown && subject !== undefined,
    }),
  );
  return { items, retryItems: () => press(items.refetch) };
}

export function App(): ReactElement {
  useAriaHiddenInert();
  const copy = useCatalog();
  const [search, refreshSearch{% if context.backend %}, path{% endif %}] = useLocationSearch();
  const session = useSignInReturn(useAuthSession(useQueryClient()), refreshSearch);
  const { partition, user } = session;
  const analyticsSetting = useConsent(session.authenticated, user?.id, session.sessionUnavailable);
  const { consent, notice, loading, choose, refresh } = analyticsSetting;
  const searchParams = new URLSearchParams(search);
{% if context.backend %}  const permissionsOpen = path === '/settings/permissions';
  const settingsOpen = !permissionsOpen && searchParams.get('page') === SETTINGS_PAGE;
  const loadsItems = !settingsOpen && !permissionsOpen;
  const { items, retryItems } = useItems(partition?.subject, loadsItems);
{% else %}  const settingsOpen = searchParams.get('page') === SETTINGS_PAGE;
  const { items, retryItems } = useItems(partition?.subject, !settingsOpen);
{% endif %}  useItemsViewedEvent(items.data, consent);

{% if context.backend %}  if (permissionsOpen) {
    return (
      <main className="shell">
        <AccountNavigation session={session} onLocationChange={refreshSearch} />
        <SignInError error={session.authError} />
        <SignInRefusalNotice session={session} />
        <SessionUnavailable session={session} />
        <PermissionsPage session={session} />
      </main>
    );
  }

{% endif %}  if (settingsOpen) {
    return (
      <main className="shell">
        <AccountNavigation session={session} onLocationChange={refreshSearch} />
        <SignInError error={session.authError} />
        <SignInRefusalNotice session={session} />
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
        <p className="lede">{copy.home.signInFirst}</p>
      )}

      {searchParams.get('page') === DELETE_PROFILE_PAGE ? (
        <DeleteProfileRoute
          signedIn={session.authenticated}
          onSignIn={() => void session.signIn({ returnTo: DELETE_PROFILE_HREF })}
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
      <ItemsPanel session={session} items={items} onRetry={retryItems} />
      <AccessibleDialogExample />

      <ConsentPanel
        onChoose={choose}
        notice={<ConsentNoticeText notice={notice} onRetry={refresh} />}
      >
        <ConsentText consent={consent} loading={loading} />
      </ConsentPanel>
    </main>
  );
}
