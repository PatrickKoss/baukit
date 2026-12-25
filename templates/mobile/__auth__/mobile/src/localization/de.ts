{% raw %}import { germanErasureCopy } from '../delete-profile-copy';

export const germanCatalog = {
  navigation: {
    primary: 'Hauptnavigation',
    collapse: 'Navigation einklappen',
    expand: 'Navigation ausklappen',
    close: 'Menü schließen',
    home: 'Startseite',
    today: 'Heute',
    workspace: 'Arbeitsbereich',
    items: 'Einträge',
    privacy: 'Datenschutz',
    notFound: 'Seite nicht gefunden',
    notFoundDetail: 'Diese Adresse führt zu keiner Seite der App.',
    openStart: 'Zur Startseite',
  },
  bootstrap: {
    loadingItems: 'Einträge werden geladen…',
  },
  home: {
    erasure: germanErasureCopy,
    emptyItems: 'Noch keine Einträge.',
    itemsTitle: 'Einträge',
    subtitle: 'Standard-OIDC-Discovery und Authorization Code mit PKCE',
    identityTitle: 'Identität',
    identity:
      'OIDC-Subject {{subject}}; Backend-Subject {{backendSubject}}; interne Nutzer-ID {{userId}}.',
    identityLoading: 'wird geladen…',
    localData: {
      'signed-out': 'Lokale Daten: abgemeldet.',
      initializing: 'Lokale Daten: werden geöffnet.',
      ready: 'Lokale Daten: bereit.',
      blocked: 'Lokale Daten: gesperrt.',
    },
    localDataOpening: 'Lokale Daten werden vorbereitet',
    localDataOpeningHint: 'Warte, bis die lokalen Daten deines Kontos bereit sind',
  },
  status: {
    unavailable: 'Der Dienst ist nicht erreichbar. Neuer Versuch um {time}.',
    crashed: 'Etwas ist schiefgelaufen',
    crashedDetail:
      'Die App hatte einen unerwarteten Fehler. Versuche es erneut, um diese Ansicht neu zu laden.',
    retry: 'Erneut versuchen',
    profileFailed: 'Dein Konto wurde nicht geladen. Du bist weiterhin angemeldet.',
    accountChanged: 'Dein Konto hat gewechselt. Lade das erneut.',
    accountMismatch:
      'Der Server hat für ein anderes Konto geantwortet. Melde dich ab und wieder an.',
    dataFailed: 'Die Daten deines Kontos konnten nicht geladen werden.',
    localDataMismatch: 'Das Konto auf dem Server passt nicht zu den lokalen Daten.',
    localDataNotClosed: 'Die lokalen Daten deines Kontos konnten nicht sicher geschlossen werden.',
    localDataNotOpened: 'Deine lokalen Daten konnten nicht geöffnet werden.',
    localDataBlocked:
      'Die lokalen Daten sind gesperrt. Melde dich erneut an oder wende dich an den Support, bevor du weitermachst.',
  },
} as const;
{% endraw -%}
