import type { ActivityAction } from '@baukit/api-runtime/activity';

import type { SupportedLocale } from '../localization/i18n';

/** What "Kind of action" offers. The names are in `copy.ts`. */
export const ACTIVITY_KINDS = ['items', 'access', 'connections', 'data'] as const;

export type ActivityKind = (typeof ACTIVITY_KINDS)[number];

type ActionLabel = Readonly<Record<SupportedLocale, string>> & { readonly kind: ActivityKind };

/** The text of each code in `backend/activity-actions.json`. A test fails when one is missing. */
export const ACTION_LABELS: Readonly<Record<string, ActionLabel>> = {
  'item.created': { kind: 'items', en: 'Item created', de: 'Eintrag angelegt' },
  'item.updated': { kind: 'items', en: 'Item changed', de: 'Eintrag geändert' },
  'item.deleted': { kind: 'items', en: 'Item deleted', de: 'Eintrag gelöscht' },
  'account.login': { kind: 'access', en: 'Signed in', de: 'Angemeldet' },
  'role.granted': { kind: 'access', en: 'Role given', de: 'Rolle vergeben' },
  'role.revoked': { kind: 'access', en: 'Role taken away', de: 'Rolle entzogen' },
  'api_token.created': {
    kind: 'connections',
    en: 'API token created',
    de: 'API-Token angelegt',
  },
  'api_token.revoked': {
    kind: 'connections',
    en: 'API token revoked',
    de: 'API-Token widerrufen',
  },
  'client_grant.created': {
    kind: 'connections',
    en: 'Assistant connected',
    de: 'Assistent verbunden',
  },
  'client_grant.changed': {
    kind: 'connections',
    en: 'Permissions of an assistant changed',
    de: 'Berechtigungen eines Assistenten geändert',
  },
  'client_grant.revoked': {
    kind: 'connections',
    en: 'Access of an assistant revoked',
    de: 'Zugriff eines Assistenten widerrufen',
  },
  'client_grant.reconnected': {
    kind: 'connections',
    en: 'Assistant connected again',
    de: 'Assistent erneut verbunden',
  },
  'data.exported': { kind: 'data', en: 'Data exported', de: 'Daten exportiert' },
  'data.opened': { kind: 'data', en: 'Account data opened', de: 'Kontodaten geöffnet' },
  'consent.granted': { kind: 'data', en: 'Consent given', de: 'Einwilligung erteilt' },
  'consent.withdrawn': { kind: 'data', en: 'Consent withdrawn', de: 'Einwilligung widerrufen' },
};

export function knownActions(language: SupportedLocale): readonly ActivityAction[] {
  return Object.entries(ACTION_LABELS).map(([code, label]) => ({
    code,
    kind: label.kind,
    label: label[language],
  }));
}
