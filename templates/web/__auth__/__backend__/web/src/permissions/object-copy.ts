const english = {
  types: {
    item: {
      legend: 'Which items it reaches',
      all: 'All items',
      only: 'Only chosen items',
      help: 'It reaches only the items you choose here. It cannot create items, and new ones are not added.',
      search: 'Search your items',
      results: 'Your items',
      none: 'You have no items yet.',
      needed: 'Choose at least one item, or select "All items".',
      count: { one: '{count} chosen item', other: '{count} chosen items' },
    },
    other: {
      legend: 'Which entries it reaches',
      all: 'All entries',
      only: 'Only chosen entries',
      help: 'It reaches only the entries you choose here. New ones are not added.',
      search: 'Search your entries',
      results: 'Your entries',
      none: 'You have no entries yet.',
      needed: 'Choose at least one entry, or select "All entries".',
      count: { one: '{count} chosen entry', other: '{count} chosen entries' },
    },
  },
  remove: 'Remove',
  unnamed: 'Without a name',
  gone: 'No longer exists',
  loadingName: 'Loading the name…',
  unknownName: 'Name not loaded',
  namesFailed: 'Could not load the names of what you chose.',
  loading: 'Loading…',
  listFailed: 'Could not load the list.',
  noMatch: 'Nothing matches your search.',
  more: 'Show more',
  full: 'You can choose at most {max}. Remove one to choose another.',
  refused: 'The server did not accept this choice. Remove what no longer exists and try again.',
  newer: 'A limit from a newer version of this app also applies, and you cannot change it here.',
  closed: 'Not available with chosen objects',
  blocked: 'Not available with chosen objects, so not saved: {permissions}.',
  lost: 'No permission uses your choice any more, so it goes away: {choice}.',
  opensAll: 'The remaining permissions then cover everything.',
} as const;

type Texts<T> = { readonly [Key in keyof T]: T[Key] extends string ? string : Texts<T[Key]> };

export type ObjectCopy = Texts<typeof english>;

const german: ObjectCopy = {
  types: {
    item: {
      legend: 'Welche Einträge erreichbar sind',
      all: 'Alle Einträge',
      only: 'Nur ausgewählte Einträge',
      help: 'Erreichbar sind nur die Einträge, die du hier auswählst. Einträge anlegen geht damit nicht, und neue kommen nicht dazu.',
      search: 'Deine Einträge durchsuchen',
      results: 'Deine Einträge',
      none: 'Du hast noch keine Einträge.',
      needed: 'Wähle mindestens einen Eintrag aus oder nimm "Alle Einträge".',
      count: { one: '{count} ausgewählter Eintrag', other: '{count} ausgewählte Einträge' },
    },
    other: {
      legend: 'Welche Objekte erreichbar sind',
      all: 'Alle Objekte',
      only: 'Nur ausgewählte Objekte',
      help: 'Erreichbar sind nur die Objekte, die du hier auswählst. Neue kommen nicht dazu.',
      search: 'Deine Objekte durchsuchen',
      results: 'Deine Objekte',
      none: 'Du hast noch keine Objekte.',
      needed: 'Wähle mindestens ein Objekt aus oder nimm "Alle Objekte".',
      count: { one: '{count} ausgewähltes Objekt', other: '{count} ausgewählte Objekte' },
    },
  },
  remove: 'Entfernen',
  unnamed: 'Ohne Namen',
  gone: 'Existiert nicht mehr',
  loadingName: 'Name wird geladen…',
  unknownName: 'Name nicht geladen',
  namesFailed: 'Die Namen deiner Auswahl konnten nicht geladen werden.',
  loading: 'Wird geladen…',
  listFailed: 'Die Liste konnte nicht geladen werden.',
  noMatch: 'Nichts passt zu deiner Suche.',
  more: 'Mehr anzeigen',
  full: 'Du kannst höchstens {max} auswählen. Entferne etwas, um etwas anderes auszuwählen.',
  refused:
    'Der Server hat diese Auswahl nicht angenommen. Entferne, was nicht mehr existiert, und versuche es erneut.',
  newer:
    'Es gilt auch eine Grenze aus einer neueren Version dieser App, die du hier nicht ändern kannst.',
  closed: 'Mit ausgewählten Objekten nicht verfügbar',
  blocked: 'Mit ausgewählten Objekten nicht verfügbar, daher nicht gespeichert: {permissions}.',
  lost: 'Keine Berechtigung nutzt deine Auswahl mehr, daher entfällt sie: {choice}.',
  opensAll: 'Die übrigen Berechtigungen gelten dann für alles.',
};

export const objectCopy = { en: english, de: german } as const;
