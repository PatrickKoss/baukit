export const englishErasureCopy = {
  title: 'Delete profile',
  description: 'Delete all your profile data and your sign-in account. This cannot be undone.',
  signInPrompt: 'Sign in to delete your account. You do not need the mobile app.',
  signIn: 'Sign in to delete your account',
  continue: 'Continue to confirmation',
  confirmation: 'Delete your profile and sign-in account permanently?',
  confirm: 'Delete profile and sign-in account',
  cancel: 'Cancel',
  busy: 'Deleting your profile and sign-in account...',
  erased: 'Your profile data and sign-in account have been deleted. You are signed out.',
  pending:
    'Your profile data has been deleted. Your sign-in account deletion is still finishing. You are signed out. You do not need to request deletion again.',
  preparationFailure: 'The deletion request could not be sent. Try again.',
  serverFailure:
    'This deletion request was rejected. Your local data and session are still available. Try again to check the same deletion request.',
  ambiguous:
    'The connection was lost before deletion could be confirmed. Try again to check the same deletion request safely.',
  localFailure:
    'Your server profile was erased, but some data could not be removed from this device. Close the app and clear its local data. Contact support if you need help.',
  signoutFailure:
    'Your server profile was erased, but sign-out failed on this device. Close the app and clear its sign-in data.',
  retry: 'Try again',
  unanswered:
    'This device asked to delete an account and got no answer. The data of that account is still here. Sign in to find out whether it was deleted, or delete the data on this device. Changes that were not synced are lost then.',
  deleteFromDevice: 'Delete the data on this device',
  deleteFromDeviceFailed: 'The data could not be deleted from this device. Try again.',
  failed:
    'Your profile data was deleted, but sign-in account deletion needs help from support. Do not request deletion again.',
  checkStatus: 'Check deletion status',
  statusExpired:
    'Your sign-in token has expired, so we cannot check the deletion status. Deletion continues on the server. You do not need to do anything.',
  statusError:
    'Your profile data is deleted. We could not check whether sign-in account deletion has finished. It continues on the server.',
} as const;

export type ErasureCopy = {
  readonly [Key in keyof typeof englishErasureCopy]: string;
};

export const germanErasureCopy: ErasureCopy = {
  title: 'Profil löschen',
  description:
    'Alle Profildaten und dein Anmeldekonto werden gelöscht. Das kann nicht rückgängig gemacht werden.',
  signInPrompt: 'Melde dich an, um dein Konto zu löschen. Die mobile App brauchst du dafür nicht.',
  signIn: 'Anmelden und Konto löschen',
  continue: 'Weiter zur Bestätigung',
  confirmation: 'Profil und Anmeldekonto endgültig löschen?',
  confirm: 'Profil und Anmeldekonto löschen',
  cancel: 'Abbrechen',
  busy: 'Profil und Anmeldekonto werden gelöscht...',
  erased: 'Deine Profildaten und dein Anmeldekonto wurden gelöscht. Du bist abgemeldet.',
  pending:
    'Deine Profildaten wurden gelöscht. Die Löschung deines Anmeldekontos läuft noch. Du bist abgemeldet. Du musst die Löschung nicht erneut anfordern.',
  preparationFailure: 'Die Löschanfrage konnte nicht gesendet werden. Versuche es erneut.',
  serverFailure:
    'Diese Löschanfrage wurde abgelehnt. Deine lokalen Daten und deine Sitzung sind noch verfügbar. Versuche es erneut, um dieselbe Löschanfrage zu prüfen.',
  ambiguous:
    'Die Verbindung wurde unterbrochen, bevor die Löschung bestätigt werden konnte. Versuche es erneut, um dieselbe Löschanfrage sicher zu prüfen.',
  localFailure:
    'Dein Profil auf dem Server wurde gelöscht. Einige Daten auf diesem Gerät konnten nicht entfernt werden. Schließe die App und lösche ihre lokalen Daten. Wende dich bei Bedarf an den Support.',
  signoutFailure:
    'Dein Profil auf dem Server wurde gelöscht. Die Abmeldung auf diesem Gerät ist fehlgeschlagen. Schließe die App und lösche ihre Anmeldedaten.',
  retry: 'Erneut versuchen',
  unanswered:
    'Dieses Gerät hat die Löschung eines Kontos angefordert und keine Antwort bekommen. Die Daten des Kontos sind noch hier. Melde dich an, um zu erfahren, ob es gelöscht wurde, oder lösche die Daten auf diesem Gerät. Nicht synchronisierte Änderungen gehen dabei verloren.',
  deleteFromDevice: 'Daten auf diesem Gerät löschen',
  deleteFromDeviceFailed:
    'Die Daten konnten nicht von diesem Gerät gelöscht werden. Versuche es erneut.',
  failed:
    'Deine Profildaten wurden gelöscht. Für die Löschung deines Anmeldekontos ist Hilfe vom Support nötig. Fordere die Löschung nicht erneut an.',
  checkStatus: 'Löschstatus prüfen',
  statusExpired:
    'Dein Anmeldetoken ist abgelaufen. Deshalb können wir den Löschstatus nicht prüfen. Die Löschung läuft auf dem Server weiter. Du musst nichts tun.',
  statusError:
    'Deine Profildaten sind gelöscht. Wir konnten nicht prüfen, ob die Löschung des Anmeldekontos abgeschlossen ist. Sie läuft auf dem Server weiter.',
};

export function deleteProfileCopy(language: string): ErasureCopy {
  return language.toLowerCase().split('-')[0] === 'de' ? germanErasureCopy : englishErasureCopy;
}
