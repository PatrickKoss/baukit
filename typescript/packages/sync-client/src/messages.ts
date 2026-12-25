import { defineCatalogSegment } from '@baukit/localization-core';

import type { SyncRefusedRowCounts } from './store.js';

export const enSync = {
  'Some entries need an update': 'Some entries need an update',
  'This version of the app cannot show some entries yet. They are safe on the server. Update the app to see them.':
    'This version of the app cannot show some entries yet. They are safe on the server. Update the app to see them.',
  "Some entries can't be shown yet": "Some entries can't be shown yet",
  'Some entries wait for other data. They are safe on the server and appear as soon as that data arrives.':
    'Some entries wait for other data. They are safe on the server and appear as soon as that data arrives.',
} as const;

export const deSync = {
  'Some entries need an update': 'Einige Einträge brauchen ein Update',
  'This version of the app cannot show some entries yet. They are safe on the server. Update the app to see them.':
    'Diese App-Version kann einige Einträge noch nicht anzeigen. Sie sind sicher auf dem Server. Aktualisiere die App, um sie zu sehen.',
  "Some entries can't be shown yet": 'Einige Einträge lassen sich noch nicht anzeigen',
  'Some entries wait for other data. They are safe on the server and appear as soon as that data arrives.':
    'Einige Einträge warten auf andere Daten. Sie sind sicher auf dem Server und erscheinen, sobald diese Daten da sind.',
} as const;

export const esSync = {
  'Some entries need an update': 'Algunas entradas necesitan una actualización',
  'This version of the app cannot show some entries yet. They are safe on the server. Update the app to see them.':
    'Esta versión de la aplicación aún no puede mostrar algunas entradas. Están seguras en el servidor. Actualiza la aplicación para verlas.',
  "Some entries can't be shown yet": 'Algunas entradas aún no se pueden mostrar',
  'Some entries wait for other data. They are safe on the server and appear as soon as that data arrives.':
    'Algunas entradas esperan otros datos. Están seguras en el servidor y aparecerán en cuanto lleguen esos datos.',
} as const;

/** The texts of `refusedRowTexts` for the app's catalog. */
export const syncMessages = defineCatalogSegment(['en', 'de', 'es'], 'en', enSync, {
  de: deSync,
  es: esSync,
});

export interface RefusedRowTexts {
  readonly title: keyof typeof enSync;
  readonly body: keyof typeof enSync;
}

const UPDATE_TEXTS: RefusedRowTexts = {
  title: 'Some entries need an update',
  body: 'This version of the app cannot show some entries yet. They are safe on the server. Update the app to see them.',
};

const WAITING_TEXTS: RefusedRowTexts = {
  title: "Some entries can't be shown yet",
  body: 'Some entries wait for other data. They are safe on the server and appear as soon as that data arrives.',
};

/**
 * The keys of the texts to show for the refused rows, or `undefined` when there is none. The hint
 * to update the app wins, because it is the one that the person can act on.
 */
export function refusedRowTexts({
  needsUpdate,
  waiting,
}: SyncRefusedRowCounts): RefusedRowTexts | undefined {
  if (needsUpdate > 0) return UPDATE_TEXTS;
  return waiting > 0 ? WAITING_TEXTS : undefined;
}
