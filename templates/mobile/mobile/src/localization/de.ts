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
    emptyItems: 'Noch keine Einträge.',
    itemsTitle: 'Einträge',
    subtitle: 'Einträge aus der gemeinsamen Backend-API',
  },
  status: {
    unavailable: 'Der Dienst ist nicht erreichbar. Neuer Versuch um {time}.',
    crashed: 'Etwas ist schiefgelaufen',
    crashedDetail:
      'Die App hatte einen unerwarteten Fehler. Versuche es erneut, um diese Ansicht neu zu laden.',
    retry: 'Erneut versuchen',
    itemsFailed: 'Die Einträge konnten nicht geladen werden.',
  },
} as const;
