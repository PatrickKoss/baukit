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
  home: {
    intro: 'Eine kleine Vite-App, die das gemeinsame Backend über TanStack Query liest.',
    signInFirst: 'Melde dich an, um dein Konto zu öffnen.',
    itemsTitle: 'Einträge',
    loadingItems: 'Einträge werden geladen…',
    emptyItems: 'Noch keine Einträge.',
    localDataOpening: 'Die lokalen Daten deines Kontos werden vorbereitet…',
    signInForItems: 'Melde dich an, um deine lokalen Daten zu öffnen.',
    itemDetail: 'Eintrag im Detail',
    backToItems: 'Zurück zu den Einträgen',
  },
  detailState: {
    loading: { title: 'Eintrag wird geladen', text: 'Bitte warte, bis der Eintrag geladen ist.' },
    invalid: {
      title: 'Ungültiger Link',
      text: 'Dieser Link enthält keine gültige Kennung eines Eintrags.',
    },
    'not-found': {
      title: 'Eintrag nicht gefunden',
      text: 'Der gesuchte Eintrag ist nicht mehr verfügbar.',
    },
    error: {
      title: 'Der Eintrag konnte nicht geladen werden',
      text: 'Prüfe deine Verbindung und versuche es erneut.',
    },
  },
  consent: {
    title: 'Datenschutz bei der Nutzungsanalyse',
    current: 'Deine Zustimmung:',
    state: { unknown: 'noch offen', granted: 'erteilt', denied: 'abgelehnt' },
    eventsDropped:
      'Ohne deine Erlaubnis verwirft die App alle Ereignisse, und die generierte App sendet von sich aus keine.',
    noEvents: 'Von sich aus sendet die App keine Ereignisse.',
    allow: 'Nutzungsanalyse erlauben',
    deny: 'Nutzungsanalyse ablehnen',
  },
  account: {
    signInWith: 'Mit {provider} anmelden',
    unreachable: 'Der Anmeldedienst ist nicht erreichbar. Du bist weiterhin angemeldet.',
    signedInAs: 'Angemeldet als {subject}; interne Nutzer-ID {id}.',
    confirming: 'wird bestätigt…',
    organization: 'Organisation {id}',
    localData: {
      'signed-out': 'Lokale Daten: abgemeldet.',
      initializing: 'Lokale Daten: werden geöffnet.',
      ready: 'Lokale Daten: bereit.',
      blocked: 'Lokale Daten: gesperrt.',
    },
    localDataNotOpened: 'Die lokalen Daten deines Kontos konnten nicht geöffnet werden.',
    localDataBlocked:
      'Die lokalen Daten sind gesperrt. Melde dich erneut an oder wende dich an den Support, bevor du weitermachst.',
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
