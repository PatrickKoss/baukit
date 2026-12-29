{% raw %}import { englishAskFirst, germanAskFirst } from './ask-first-copy';
import { englishObjects, germanObjects } from './object-copy';
import { englishQuestions, germanQuestions } from './question-copy';

export const englishPermissions = {
  objects: englishObjects,
  title: 'Assistants and API tokens',
  intro: 'See who can reach your data besides you, what they may do, and take the access away.',
  loadingAccount: 'Loading your account…',
  loadFailed: {
    permissions: 'Could not load the list of permissions.',
    agents: 'Could not load your assistants.',
    tokens: 'Could not load your API tokens.',
  },
  settings: {
    text: 'Assistants and API tokens can act for you in this app.',
    link: 'Manage assistants and API tokens',
  },
  questions: englishQuestions,
  askFirst: englishAskFirst,
  agents: {
    title: 'Connected assistants',
    text: 'An assistant connects itself when you sign in to this app from there. It can pass on what it may read, for example when a text it reads tells it to. Allow only what it needs.',
    empty: 'No assistant is connected.',
    loading: 'Loading your assistants…',
    clientId: 'Client ID: {{id}}',
    noPermissions: 'It may do nothing at the moment.',
    changed: 'The permissions of {{name}} are saved.',
    revoked: '{{name}} no longer has access.',
    reconnected: '{{name}} is connected again with the default permissions.',
  },
  tokens: {
    title: 'API tokens',
    text: 'A program that has a token acts as you, within the permissions of the token.',
    empty: 'You have no API tokens.',
    loading: 'Loading your API tokens…',
    prefix: 'Starts with {{prefix}}',
    revoked: 'The token {{name}} no longer works.',
  },
  state: {
    active: 'Active until {{date}}',
    expires_soon: 'Expires soon, on {{date}}',
    expired: 'Expired on {{date}}',
    revoked: 'Revoked on {{date}}',
  },
  created: 'Created on {{date}}',
  lastUsed: 'Last used on {{date}}',
  neverUsed: 'Never used',
  opensDialog: 'Opens a dialog.',
  change: 'Change',
  revoke: 'Revoke',
  reconnect: 'Reconnect',
  cancel: 'Cancel',
  save: 'Save',
  saving: 'Saving…',
  form: {
    newToken: 'New token',
    newTokenTitle: 'Create an API token',
    createToken: 'Create token',
    changeTitle: 'Change {{name}}',
    name: 'Token name',
    nameHelp: 'Where you use it, for example the name of a program.',
    label: 'Your name for this assistant',
    labelHelp: 'Leave it empty to see the client ID.',
    expiry: 'Valid for',
    expiryHint: 'After this time the access ends by itself.',
    keepExpiry: 'No change, until {{date}}',
    days: '{{days}} days from now',
    risks:
      'You are adding permissions that are hard to undo or reach outside this app: {{permissions}}. Continue only if you trust the program that gets them.',
    unknownHelp: 'This app no longer offers these permissions. You can remove them.',
  },
  limits: {
    title: 'Limits per day',
    reset: 'The count starts again every day at {{time}}, which is midnight UTC.',
    field: {
      writeLimitPerDay: 'Most changes per day',
      spendLimitPerDay: 'Most to spend per day',
    },
    writeHelp:
      'Counts everything that does more than read, such as creating, changing or deleting. Leave it empty for no limit.',
    spendHelp: 'Counts in the unit this app spends, such as credits. Leave it empty for no limit.',
    spendNeeded:
      'You need this limit because you allow spending. It counts in the unit this app spends, such as credits.',
    error: 'Enter a whole number from {{min}} to {{max}}.',
    set: {
      writeLimitPerDay: 'Changes per day: at most {{limit}}',
      spendLimitPerDay: 'Spending per day: at most {{limit}}',
    },
    none: {
      writeLimitPerDay: 'Changes per day: no limit',
      spendLimitPerDay: 'Spending per day: no limit',
    },
  },
  fieldError: {
    name: 'Enter a name with at most 100 characters.',
    label: 'Enter at most 100 characters.',
    permissions: 'Choose at least one permission.',
    expiry: 'Choose how long it is valid, 365 days at most.',
  },
  secret: {
    title: 'Your new token {{name}}',
    text: 'Copy the token now. It is not shown again after you leave this page.',
    copy: 'Copy token',
    copied: 'The token is copied.',
    copyFailed: 'Copying did not work. Select the token and copy it.',
    copyFailedCovered:
      'Copying did not work. Try again. If it keeps failing, revoke this token and create a new one.',
    done: 'Hide token',
  },
  confirm: {
    revokeAgentTitle: 'Revoke access of {{name}}?',
    revokeAgentText:
      'The assistant can no longer read or change anything. You can reconnect it later.',
    revokeTokenTitle: 'Revoke the token {{name}}?',
    revokeTokenText: 'Programs with this token stop working at once. You cannot undo this.',
    reconnectTitle: 'Reconnect {{name}}?',
    reconnectText:
      'The assistant comes back with the default permissions, not with the ones it had before. You can change them afterwards.',
  },
  groups: {
    read: 'Read',
    write: 'Create and change',
    delete: 'Delete',
    send: 'Send',
    spend: 'Spend money',
    fetch: 'Open web addresses',
    unknown: 'No longer offered',
  },
  failure: {
    invalid_fields: 'The server did not accept these values. Check them and try again.',
    unknown_permission:
      'This app no longer offers these permissions: {{permissions}}. Remove them and try again.',
    token_limit_reached: 'You have the most active tokens this app allows. Revoke one first.',
    daily_limit_reached:
      'The limit for today is used up. It goes on at {{time}}. You can also raise the limit.',
    operation_id_reused:
      'This operation was already sent once, so nothing was done now. Start it again.',
    not_found: 'This access has ended in the meantime. The list is up to date again.',
    already_approved: 'You already approved this, perhaps on another device.',
    already_rejected: 'You already rejected this, perhaps on another device. Nothing was changed.',
    no_longer_waits:
      'This question has ended in the meantime, so nothing was changed. The assistant or token can ask again.',
    action_outdated:
      'This changed after the question, so nothing was done. The assistant or token can ask again.',
    signed_out: 'Your session has ended. Sign in again.',
    account_changed:
      'Your account changed. Sign in with the earlier account to see if the change was saved.',
    not_allowed: 'Your session may not change this. Sign in again.',
    too_many_requests: 'That was too often. Wait a moment, then try again.',
    unavailable: 'The service is unavailable, so nothing was changed. Try again later.',
    no_answer:
      'The server did not answer. The change may have worked. Check the list before you try again.',
    token_may_exist:
      'The answer of the server did not arrive. The token may exist, but it cannot be shown any more. If it is in the list, revoke it and create a new one.',
    unexpected: 'That did not work. Check the list, then try again.',
  },
};

export const germanPermissions: typeof englishPermissions = {
  objects: germanObjects,
  title: 'Assistenten und API-Token',
  intro:
    'Sieh nach, wer außer dir an deine Daten kommt und was erlaubt ist, und nimm den Zugriff zurück.',
  loadingAccount: 'Dein Konto wird geladen…',
  loadFailed: {
    permissions: 'Die Liste der Berechtigungen konnte nicht geladen werden.',
    agents: 'Deine Assistenten konnten nicht geladen werden.',
    tokens: 'Deine API-Token konnten nicht geladen werden.',
  },
  settings: {
    text: 'Assistenten und API-Token können in dieser App für dich handeln.',
    link: 'Assistenten und API-Token verwalten',
  },
  questions: germanQuestions,
  askFirst: germanAskFirst,
  agents: {
    title: 'Verbundene Assistenten',
    text: 'Ein Assistent verbindet sich, wenn du dich von dort bei dieser App anmeldest. Was er lesen darf, kann er weitergeben, zum Beispiel wenn ihn ein gelesener Text dazu auffordert. Erlaube nur, was er braucht.',
    empty: 'Kein Assistent ist verbunden.',
    loading: 'Deine Assistenten werden geladen…',
    clientId: 'Client-ID: {{id}}',
    noPermissions: 'Zurzeit ist nichts erlaubt.',
    changed: 'Die Berechtigungen von {{name}} sind gespeichert.',
    revoked: '{{name}} hat keinen Zugriff mehr.',
    reconnected: '{{name}} ist wieder verbunden, mit den Standardberechtigungen.',
  },
  tokens: {
    title: 'API-Token',
    text: 'Ein Programm mit einem Token handelt in deinem Namen, soweit das Token es erlaubt.',
    empty: 'Du hast keine API-Token.',
    loading: 'Deine API-Token werden geladen…',
    prefix: 'Beginnt mit {{prefix}}',
    revoked: 'Das Token {{name}} funktioniert nicht mehr.',
  },
  state: {
    active: 'Gültig bis {{date}}',
    expires_soon: 'Läuft bald ab, am {{date}}',
    expired: 'Abgelaufen am {{date}}',
    revoked: 'Widerrufen am {{date}}',
  },
  created: 'Erstellt am {{date}}',
  lastUsed: 'Zuletzt benutzt am {{date}}',
  neverUsed: 'Noch nie benutzt',
  opensDialog: 'Öffnet einen Dialog.',
  change: 'Ändern',
  revoke: 'Widerrufen',
  reconnect: 'Neu verbinden',
  cancel: 'Abbrechen',
  save: 'Speichern',
  saving: 'Wird gespeichert…',
  form: {
    newToken: 'Neues Token',
    newTokenTitle: 'API-Token erstellen',
    createToken: 'Token erstellen',
    changeTitle: '{{name}} ändern',
    name: 'Name des Tokens',
    nameHelp: 'Wo du es benutzt, zum Beispiel der Name eines Programms.',
    label: 'Dein Name für diesen Assistenten',
    labelHelp: 'Lass das Feld leer, um die Client-ID zu sehen.',
    expiry: 'Gültigkeit',
    expiryHint: 'Danach endet der Zugriff von selbst.',
    keepExpiry: 'Unverändert, bis {{date}}',
    days: '{{days}} Tage ab jetzt',
    risks:
      'Du fügst Berechtigungen hinzu, die sich schwer rückgängig machen lassen oder über diese App hinausgehen: {{permissions}}. Fahre nur fort, wenn du dem Programm vertraust, das sie bekommt.',
    unknownHelp: 'Diese App bietet diese Berechtigungen nicht mehr an. Du kannst sie entfernen.',
  },
  limits: {
    title: 'Grenzen pro Tag',
    reset: 'Die Zählung beginnt jeden Tag um {{time}} neu, das ist Mitternacht UTC.',
    field: {
      writeLimitPerDay: 'Höchstens so viele Änderungen pro Tag',
      spendLimitPerDay: 'Höchstens so viel ausgeben pro Tag',
    },
    writeHelp:
      'Zählt alles, was mehr tut als lesen, zum Beispiel anlegen, ändern oder löschen. Lass das Feld leer, wenn es keine Grenze geben soll.',
    spendHelp:
      'Zählt in der Einheit, die diese App ausgibt, zum Beispiel Credits. Lass das Feld leer, wenn es keine Grenze geben soll.',
    spendNeeded:
      'Diese Grenze ist nötig, weil du das Ausgeben erlaubst. Sie zählt in der Einheit, die diese App ausgibt, zum Beispiel Credits.',
    error: 'Gib eine ganze Zahl von {{min}} bis {{max}} ein.',
    set: {
      writeLimitPerDay: 'Änderungen pro Tag: höchstens {{limit}}',
      spendLimitPerDay: 'Ausgaben pro Tag: höchstens {{limit}}',
    },
    none: {
      writeLimitPerDay: 'Änderungen pro Tag: keine Grenze',
      spendLimitPerDay: 'Ausgaben pro Tag: keine Grenze',
    },
  },
  fieldError: {
    name: 'Gib einen Namen mit höchstens 100 Zeichen ein.',
    label: 'Gib höchstens 100 Zeichen ein.',
    permissions: 'Wähle mindestens eine Berechtigung aus.',
    expiry: 'Wähle eine Gültigkeit von höchstens 365 Tagen.',
  },
  secret: {
    title: 'Dein neues Token {{name}}',
    text: 'Kopiere das Token jetzt. Wenn du diese Seite verlässt, wird es nicht noch einmal angezeigt.',
    copy: 'Token kopieren',
    copied: 'Das Token ist kopiert.',
    copyFailed: 'Das Kopieren hat nicht geklappt. Markiere das Token und kopiere es.',
    copyFailedCovered:
      'Das Kopieren hat nicht geklappt. Versuche es erneut. Wenn es weiter nicht klappt, widerrufe dieses Token und erstelle ein neues.',
    done: 'Token ausblenden',
  },
  confirm: {
    revokeAgentTitle: 'Zugriff von {{name}} widerrufen?',
    revokeAgentText:
      'Der Assistent kann dann nichts mehr lesen oder ändern. Du kannst ihn später neu verbinden.',
    revokeTokenTitle: 'Token {{name}} widerrufen?',
    revokeTokenText:
      'Programme mit diesem Token funktionieren sofort nicht mehr. Das kannst du nicht rückgängig machen.',
    reconnectTitle: '{{name}} neu verbinden?',
    reconnectText:
      'Der Assistent kommt mit den Standardberechtigungen zurück, nicht mit denen von vorher. Du kannst sie danach ändern.',
  },
  groups: {
    read: 'Lesen',
    write: 'Anlegen und ändern',
    delete: 'Löschen',
    send: 'Senden',
    spend: 'Geld ausgeben',
    fetch: 'Webadressen öffnen',
    unknown: 'Nicht mehr angeboten',
  },
  failure: {
    invalid_fields:
      'Der Server hat diese Angaben nicht angenommen. Prüfe sie und versuche es erneut.',
    unknown_permission:
      'Diese App bietet diese Berechtigungen nicht mehr an: {{permissions}}. Entferne sie und versuche es erneut.',
    token_limit_reached:
      'Du hast schon so viele aktive Token, wie diese App erlaubt. Widerrufe zuerst eines.',
    daily_limit_reached:
      'Die Grenze für heute ist erreicht. Um {{time}} geht es weiter. Du kannst die Grenze auch erhöhen.',
    operation_id_reused:
      'Dieser Vorgang wurde schon einmal gesendet, deshalb ist jetzt nichts passiert. Starte ihn neu.',
    not_found: 'Dieser Zugriff ist inzwischen beendet. Die Liste ist wieder aktuell.',
    already_approved: 'Du hast schon zugestimmt, vielleicht auf einem anderen Gerät.',
    already_rejected:
      'Du hast schon abgelehnt, vielleicht auf einem anderen Gerät. Nichts wurde geändert.',
    no_longer_waits:
      'Diese Frage ist inzwischen beendet, deshalb wurde nichts geändert. Der Assistent oder das Token kann neu fragen.',
    action_outdated:
      'Das hat sich nach der Frage geändert, deshalb ist nichts passiert. Der Assistent oder das Token kann neu fragen.',
    signed_out: 'Deine Sitzung ist beendet. Melde dich erneut an.',
    account_changed:
      'Dein Konto hat gewechselt. Melde dich mit dem vorigen Konto an, um zu sehen, ob die Änderung gespeichert wurde.',
    not_allowed: 'Deine Sitzung darf das nicht ändern. Melde dich erneut an.',
    too_many_requests: 'Das war zu oft. Warte einen Moment und versuche es erneut.',
    unavailable:
      'Der Dienst ist nicht erreichbar, deshalb wurde nichts geändert. Versuche es später erneut.',
    no_answer:
      'Der Server hat nicht geantwortet. Vielleicht hat die Änderung geklappt. Prüfe die Liste, bevor du es erneut versuchst.',
    token_may_exist:
      'Die Antwort des Servers kam nicht an. Vielleicht gibt es das Token schon, aber es lässt sich nicht mehr anzeigen. Wenn es in der Liste steht, widerrufe es und erstelle ein neues.',
    unexpected: 'Das hat nicht geklappt. Prüfe die Liste und versuche es erneut.',
  },
};
{% endraw %}