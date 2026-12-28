import type { SupportedLocale } from '../localization/i18n';

/** The text of each permission in `backend/permissions.json`. A test fails when one is missing. */
export const PERMISSION_LABELS: Readonly<
  Record<string, Readonly<Record<SupportedLocale, string>>>
> = {
  'items:read': { en: 'See your items', de: 'Deine Einträge sehen' },
  'items:write': { en: 'Create and change items', de: 'Einträge anlegen und ändern' },
  'items:delete': { en: 'Delete items', de: 'Einträge löschen' },
};

/** The text of a scope, or a readable form of the scope when it has none. */
export function permissionLabel(language: SupportedLocale, scope: string): string {
  const label = PERMISSION_LABELS[scope];
  if (label !== undefined) return label[language];
  const [resource, ...action] = scope.split(':');
  return [resource, action.join(':')]
    .filter((part) => part !== '')
    .join(': ')
    .replaceAll(/[_-]/gu, ' ');
}
