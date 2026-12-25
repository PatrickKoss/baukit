import { defineCatalogSegment } from '@baukit/localization-core';

export const enSync = {
  'Some entries need an update': 'Some entries need an update',
  'This version of the app cannot show some entries yet. They are safe on the server. Update the app to see them.':
    'This version of the app cannot show some entries yet. They are safe on the server. Update the app to see them.',
} as const;

export const deSync = {
  'Some entries need an update': 'Einige Einträge brauchen ein Update',
  'This version of the app cannot show some entries yet. They are safe on the server. Update the app to see them.':
    'Diese App-Version kann einige Einträge noch nicht anzeigen. Sie sind sicher auf dem Server. Aktualisiere die App, um sie zu sehen.',
} as const;

export const esSync = {
  'Some entries need an update': 'Algunas entradas necesitan una actualización',
  'This version of the app cannot show some entries yet. They are safe on the server. Update the app to see them.':
    'Esta versión de la aplicación aún no puede mostrar algunas entradas. Están seguras en el servidor. Actualiza la aplicación para verlas.',
} as const;

/** The texts to show while `refusedRows.count` in the sync status is above zero. */
export const syncMessages = defineCatalogSegment(['en', 'de', 'es'], 'en', enSync, {
  de: deSync,
  es: esSync,
});
