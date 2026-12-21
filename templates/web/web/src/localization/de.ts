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
  },
  status: {
    unavailable: 'Der Dienst ist nicht erreichbar. Neuer Versuch um {time}.',
    itemsFailed: 'Die Einträge konnten nicht geladen werden.',
    accountChanged: 'Dein Konto hat gewechselt. Lade das erneut.',
    retry: 'Erneut versuchen',
    crashed: 'Etwas ist schiefgelaufen',
    crashedDetail:
      'Die Seite hatte einen unerwarteten Fehler. Lade sie neu, um es erneut zu versuchen.',
    reload: 'Neu laden',
    configUnavailable: 'Die App konnte ihre Konfiguration nicht laden',
    configUnavailableDetail:
      'Lade die Seite neu. Wenn das wieder passiert, ist der Server falsch konfiguriert.',
  },
} as const;
