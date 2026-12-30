{% raw %}import { SETTINGS_LABELS } from '@baukit/preferences-core/settings';

import { COLOR_NAMES } from './accent-presets';

export const englishSettings = {
  ...SETTINGS_LABELS.en,
  colors: COLOR_NAMES.en,
  choiceHint: 'The app saves your choice at once',
  saveFailed: 'Could not save your choice. Try again.',
  signedInAs: 'Signed in as {{subject}}',
  signIn: 'Sign in',
  signInToAccount: 'Sign in to your account.',
  signInWith: 'Sign in with {{provider}}',
  preparingSignIn: 'Preparing sign in...',
  signInCancelled: 'Sign in cancelled. You can try again.',
  sessionExpired: 'Your session expired. Sign in again to continue.',
  signingOut: 'Signing out…',
  finishingSignIn: 'Finishing sign-in…',
  openingRegistration: 'Opening registration…',
  signInStopped: 'Sign-in did not finish. Sign in again.',
  sessionUnavailable:
    'The server cannot be reached. You stay signed in, and the app keeps trying by itself.',
  signInFailed: 'Signing in did not work. Try again.',
  signInUnreachable: 'The sign-in service did not answer. Check your connection, then try again.',
  sessionNotRenewed: 'Your session could not be renewed. Check your connection, or sign in again.',
  signOutFailed: 'Could not sign out. Try again.',
  createAccount: 'Create account',
  signInRefusal: {
    already_signed_in: {
      register:
        'This browser is already signed in. Continue with that account, or sign out to create a new one.',
      login:
        'This browser is already signed in. Continue with that account, or sign out to use another one.',
    },
    access_denied: 'You declined access, so you are not signed in. Sign in again to continue.',
    other: 'The sign-in service stopped with an error. Sign in again, or sign out and start over.',
    continue: 'Continue',
    signInAgain: 'Sign in again',
    signOutFirst: { register: 'Sign out and create account', login: 'Sign out and start over' },
    signOutFailed: 'Signing out did not work. Try again.',
  },
  privacyPage: {
    title: 'Analytics privacy',
    detail:
      'Analytics starts with no consent. Use App settings to allow or deny analytics. The generated app sends no analytics events to a provider.',
  },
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
  signIn: 'Anmelden',
  signInToAccount: 'Melde dich bei deinem Konto an.',
  signInWith: 'Mit {{provider}} anmelden',
  preparingSignIn: 'Die Anmeldung wird vorbereitet…',
  signInCancelled: 'Du hast die Anmeldung abgebrochen. Du kannst es erneut versuchen.',
  sessionExpired: 'Deine Sitzung ist abgelaufen. Melde dich erneut an, um fortzufahren.',
  signingOut: 'Du wirst abgemeldet…',
  finishingSignIn: 'Die Anmeldung wird abgeschlossen…',
  openingRegistration: 'Registrierung wird geöffnet…',
  signInStopped: 'Die Anmeldung wurde nicht abgeschlossen. Melde dich erneut an.',
  sessionUnavailable:
    'Der Server ist nicht erreichbar. Du bleibst angemeldet, und die App versucht es von selbst weiter.',
  signInFailed: 'Anmelden hat nicht geklappt. Versuche es erneut.',
  signInUnreachable:
    'Der Anmeldedienst hat nicht geantwortet. Prüfe deine Verbindung und versuche es erneut.',
  sessionNotRenewed:
    'Deine Sitzung wurde nicht verlängert. Prüfe deine Verbindung oder melde dich erneut an.',
  signOutFailed: 'Abmelden hat nicht geklappt. Versuche es erneut.',
  createAccount: 'Konto erstellen',
  signInRefusal: {
    already_signed_in: {
      register:
        'Dieser Browser ist schon angemeldet. Fahre mit diesem Konto fort oder melde dich ab, um ein neues zu erstellen.',
      login:
        'Dieser Browser ist schon angemeldet. Fahre mit diesem Konto fort oder melde dich ab, um ein anderes zu verwenden.',
    },
    access_denied:
      'Du hast den Zugriff abgelehnt, deshalb bist du nicht angemeldet. Melde dich erneut an, um fortzufahren.',
    other:
      'Der Anmeldedienst hat mit einem Fehler abgebrochen. Melde dich erneut an oder melde dich ab und beginne neu.',
    continue: 'Fortfahren',
    signInAgain: 'Erneut anmelden',
    signOutFirst: { register: 'Abmelden und Konto erstellen', login: 'Abmelden und neu beginnen' },
    signOutFailed: 'Die Abmeldung hat nicht geklappt. Versuche es erneut.',
  },
  privacyPage: {
    title: 'Datenschutz bei der Nutzungsanalyse',
    detail:
      'Ohne deine Zustimmung bleibt die Nutzungsanalyse aus. In den App-Einstellungen kannst du sie erlauben oder ablehnen. Die generierte App sendet keine Analyse-Ereignisse an einen Anbieter.',
  },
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
