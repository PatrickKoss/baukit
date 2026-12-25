{% raw %}import type { ReactElement } from 'react';
import { queryOptions, useQuery } from '@tanstack/react-query';
import { useAriaHiddenInert } from '@baukit/a11y-core/web';

import { NavigationShell } from './navigation-shell';
import { AccessibleDialogExample } from './accessible-dialog';
import { listItems } from './api';
import { useItemsViewedEvent, useLocationSearch } from './app-hooks';
import { ConsentPanel, ItemDetail, ItemList, ItemsFailure } from './app-panels';
import { useConsent } from './consent';
import { useCatalog } from './localization/catalog';
import { useLanguage } from './localization/language';
import { usePressedLoad } from './pressed-load';
import { settingsCopy } from './settings/copy';
import { isSettingsAddress, SETTINGS_HREF, SETTINGS_PAGE } from './settings/page';
import { SettingsPage } from './settings/settings-page';

import { PRODUCT_NAME } from './product';

export function App(): ReactElement {
  useAriaHiddenInert();
  const { consent, choose } = useConsent();
  const [search, refreshSearch] = useLocationSearch();
  const searchParams = new URLSearchParams(search);
  const settingsOpen = searchParams.get('page') === SETTINGS_PAGE;
  const { queryFn, press } = usePressedLoad(listItems);
  const items = useQuery(
    queryOptions({ queryKey: ['items'], queryFn, enabled: !settingsOpen }),
  );
  useItemsViewedEvent(items.data, consent);
  const { menu } = settingsCopy[useLanguage()];
  const copy = useCatalog();
  const navigation = (
    <NavigationShell
      onLocationChange={refreshSearch}
      profile={{
        label: menu.settings,
        initials: 'A',
        renderAvatar: ({ size }) => (
          <svg width={size} height={size} viewBox="0 0 24 24" fill="none">
            <path
              d="M4 7h9m4 0h3M4 17h3m4 0h9M15 4v6M9 14v6"
              stroke="currentColor"
              strokeWidth="2"
              strokeLinecap="round"
            />
          </svg>
        ),
        href: SETTINGS_HREF,
        matches: isSettingsAddress,
      }}
    />
  );
  if (settingsOpen) {
    return (
      <>
        {navigation}
        <main className="shell">
          <SettingsPage analytics={{ consent, choose }} />
        </main>
      </>
    );
  }

  return (
    <>
      {navigation}
      <main className="shell">
        <p className="eyebrow">BAUKIT WEB</p>
        <h1>{PRODUCT_NAME}</h1>
        <p className="lede">{copy.home.intro}</p>

        <ItemDetail detailId={searchParams.get('item')} items={items} />

        <section className="panel" aria-labelledby="items-title">
          <h2 id="items-title">{copy.home.itemsTitle}</h2>
          {items.isPending ? <p className="muted">{copy.home.loadingItems}</p> : null}
          <ItemsFailure error={items.error} onRetry={() => press(items.refetch)} />
          {items.data?.length === 0 ? <p className="muted">{copy.home.emptyItems}</p> : null}
          <ItemList items={items.data} />
        </section>

        <AccessibleDialogExample />

        <ConsentPanel onChoose={choose}>
          {copy.consent.current} <strong>{copy.consent.state[consent]}</strong>.{' '}
          {copy.consent.eventsDropped}
        </ConsentPanel>
      </main>
    </>
  );
}
{% endraw -%}
