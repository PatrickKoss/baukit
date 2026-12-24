import { germanErasureCopy } from '../delete-profile-copy';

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
  },
} as const;
