{% raw %}import { SETTINGS_LABELS } from '@baukit/preferences-core/settings';

import { COLOR_NAMES } from './accent-presets';

export const englishSettings = {
  ...SETTINGS_LABELS.en,
  colors: COLOR_NAMES.en,
  choiceHint: 'The app saves your choice at once',
  saveFailed: 'Could not save your choice. Try again.',
  signedInAs: 'Signed in as {{subject}}',
  signingOut: 'Signing out…',
  finishingSignIn: 'Finishing sign-in…',
  signInStopped: 'Sign-in did not finish. Sign in again.',
  signOutFailed: 'Could not sign out. Try again.',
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
      global_privacy_control:
        'A browser signed in to your account asked not to be tracked, so analytics is off.',
      not_saved: 'We could not confirm your choice with the server.',
    },
  },
} as const;

export const germanSettings = {
  ...SETTINGS_LABELS.de,
  colors: COLOR_NAMES.de,
  choiceHint: 'Die App speichert deine Auswahl sofort',
  saveFailed: 'Deine Auswahl wurde nicht gespeichert. Versuche es erneut.',
  signedInAs: 'Angemeldet als {{subject}}',
  signingOut: 'Du wirst abgemeldet…',
  finishingSignIn: 'Die Anmeldung wird abgeschlossen…',
  signInStopped: 'Die Anmeldung wurde nicht abgeschlossen. Melde dich erneut an.',
  signOutFailed: 'Abmelden hat nicht geklappt. Versuche es erneut.',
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
        'Ein Browser mit deinem Konto hat dem Tracking widersprochen, deshalb ist die Analyse aus.',
      not_saved: 'Wir konnten deine Auswahl nicht mit dem Server abgleichen.',
    },
  },
} as const;
{% endraw -%}
