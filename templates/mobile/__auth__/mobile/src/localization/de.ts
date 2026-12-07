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
  },
  bootstrap: {
    loadingItems: 'Einträge werden geladen…',
  },
  home: {
    erasure: germanErasureCopy,
    emptyItems: 'Noch keine Einträge.',
    itemsTitle: 'Einträge',
    consentNotice: {
      policy_changed: 'Die Datenschutzerklärung hat sich geändert. Bitte wähle erneut.',
      global_privacy_control:
        'Ein Browser mit deinem Konto hat dem Tracking widersprochen, deshalb ist die Analyse aus.',
      not_saved: 'Wir konnten deine Auswahl nicht mit dem Server abgleichen.',
    },
  },
  status: {
    unavailable: 'Der Dienst ist nicht erreichbar. Neuer Versuch um {time}.',
    crashed: 'Etwas ist schiefgelaufen',
    crashedDetail:
      'Die App hatte einen unerwarteten Fehler. Versuche es erneut, um diese Ansicht neu zu laden.',
    retry: 'Erneut versuchen',
  },
} as const;
