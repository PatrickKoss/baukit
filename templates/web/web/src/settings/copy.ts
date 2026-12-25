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
  openingRegistration: 'Opening registration…',
  signInStopped: 'Sign-in did not finish. Sign in again.',
  signInNotOpened: 'Could not open sign-in. Try again.',
  signInFailed: 'Signing in did not work. Try again.',
  signInUnreachable: 'The sign-in service did not answer. Check your connection, then try again.',
  sessionNotRenewed: 'Your session could not be renewed. Check your connection, or sign in again.',
  localDataNotClosed: 'Could not close local account data.',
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
  openingRegistration: 'Registrierung wird geöffnet…',
  signInStopped: 'Die Anmeldung wurde nicht abgeschlossen. Melde dich erneut an.',
  signInNotOpened: 'Die Anmeldung konnte nicht geöffnet werden. Versuche es erneut.',
  signInFailed: 'Anmelden hat nicht geklappt. Versuche es erneut.',
  signInUnreachable:
    'Der Anmeldedienst hat nicht geantwortet. Prüfe deine Verbindung und versuche es erneut.',
  sessionNotRenewed:
    'Deine Sitzung wurde nicht verlängert. Prüfe deine Verbindung oder melde dich erneut an.',
  localDataNotClosed: 'Die lokalen Daten deines Kontos konnten nicht geschlossen werden.',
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
