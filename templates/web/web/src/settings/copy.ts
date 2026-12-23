import { SETTINGS_LABELS } from '@baukit/preferences-core/settings';

import type { Language } from '../localization/language';
import { COLOR_NAMES } from './accent-presets';

const english = {
  ...SETTINGS_LABELS.en,
  colors: COLOR_NAMES.en,
  signingOut: 'Signing out…',
  signOutFailed: 'Could not sign out. You are still signed in.',
  signOutUnconfirmed:
    'You are signed out in this browser, but the server did not confirm it. Sign in and sign out again.',
  finishingSignIn: 'Finishing sign-in…',
  signInStopped: 'Sign-in did not finish. Sign in again.',
  analytics: {
    title: 'Usage analytics',
    loading: 'Loading your choice…',
    state: {
      unknown: 'You have not chosen yet. The app sends no usage data.',
      granted: 'Usage analytics is on.',
      denied: 'Usage analytics is off.',
    },
    allow: 'Allow',
    deny: 'Deny',
    checkAgain: 'Check again',
    notice: {
      policy_changed: 'The privacy policy changed. Please choose again.',
      global_privacy_control: 'Your browser asks sites not to track you, so analytics is off.',
      not_saved: 'We could not confirm your choice with the server.',
    },
  },
} as const;

const german = {
  ...SETTINGS_LABELS.de,
  colors: COLOR_NAMES.de,
  signingOut: 'Du wirst abgemeldet…',
  signOutFailed: 'Die Abmeldung hat nicht geklappt. Du bist weiterhin angemeldet.',
  signOutUnconfirmed:
    'Du bist in diesem Browser abgemeldet, aber der Server hat das nicht bestätigt. Melde dich an und wieder ab.',
  finishingSignIn: 'Die Anmeldung wird abgeschlossen…',
  signInStopped: 'Die Anmeldung wurde nicht abgeschlossen. Melde dich erneut an.',
  analytics: {
    title: 'Nutzungsanalyse',
    loading: 'Deine Auswahl wird geladen…',
    state: {
      unknown: 'Du hast noch nicht gewählt. Die App sendet keine Nutzungsdaten.',
      granted: 'Die Nutzungsanalyse ist an.',
      denied: 'Die Nutzungsanalyse ist aus.',
    },
    allow: 'Erlauben',
    deny: 'Ablehnen',
    checkAgain: 'Erneut prüfen',
    notice: {
      policy_changed: 'Die Datenschutzerklärung hat sich geändert. Bitte wähle erneut.',
      global_privacy_control:
        'Dein Browser hat dem Tracking widersprochen, deshalb ist die Analyse aus.',
      not_saved: 'Wir konnten deine Auswahl nicht mit dem Server abgleichen.',
    },
  },
} as const;

export const settingsCopy = { en: english, de: german } as const satisfies Record<Language, object>;
