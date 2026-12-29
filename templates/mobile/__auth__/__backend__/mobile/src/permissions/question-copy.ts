{% raw %}export const englishQuestions = {
  title: 'Questions for you',
  text: 'An assistant or API token that may not do something alone asks here first. Nothing happens until you approve it.',
  empty: 'No assistant and no API token waits for an answer.',
  loading: 'Loading the questions…',
  loadFailed: 'Could not load the questions for you.',
  unknownKind: 'Something that this version of the app does not know',
  asked: 'Asked by {{name}} on {{time}}.',
  someAgent: 'an assistant',
  someToken: 'an API token',
  targetChanged:
    'This changed after the question, so you can no longer approve it. The assistant or token can ask again.',
  targetGone: 'This no longer exists, so there is nothing left to approve.',
  state: {
    pending: 'Waits for your answer until {{time}}.',
    done: 'You approved it on {{time}}.',
    rejected: 'You rejected it on {{time}}.',
    cancelled: 'Ended without an answer on {{time}}.',
  },
  notSent: 'It was not sent, because the assistant or token had lost its access on {{time}}.',
  approve: 'Approve',
  reject: 'Reject',
  rejectHint: 'Answers no at once.',
  confirmTitle: 'Approve this?',
  confirmText: '{{what}}. It happens as soon as you approve it.',
  answered: {
    approve: 'Approved: {{what}}.',
    reject: 'Rejected: {{what}}. Nothing was changed.',
  },
};

export const germanQuestions: typeof englishQuestions = {
  title: 'Fragen an dich',
  text: 'Ein Assistent oder API-Token, der etwas nicht allein tun darf, fragt hier zuerst. Bis du zustimmst, passiert nichts.',
  empty: 'Kein Assistent und kein API-Token wartet auf eine Antwort.',
  loading: 'Die Fragen werden geladen…',
  loadFailed: 'Die Fragen an dich konnten nicht geladen werden.',
  unknownKind: 'Etwas, das diese Version der App nicht kennt',
  asked: 'Gefragt von {{name}} am {{time}}.',
  someAgent: 'einem Assistenten',
  someToken: 'einem API-Token',
  targetChanged:
    'Das hat sich nach der Frage geändert, deshalb kannst du nicht mehr zustimmen. Der Assistent oder das Token kann neu fragen.',
  targetGone: 'Das gibt es nicht mehr, deshalb kannst du nicht mehr zustimmen.',
  state: {
    pending: 'Wartet bis {{time}} auf deine Antwort.',
    done: 'Du hast am {{time}} zugestimmt.',
    rejected: 'Du hast am {{time}} abgelehnt.',
    cancelled: 'Ohne Antwort beendet am {{time}}.',
  },
  notSent:
    'Es wurde nicht gesendet, weil der Assistent oder das Token am {{time}} keinen Zugriff mehr hatte.',
  approve: 'Zustimmen',
  reject: 'Ablehnen',
  rejectHint: 'Lehnt sofort ab.',
  confirmTitle: 'Dem zustimmen?',
  confirmText: '{{what}}. Es passiert, sobald du zustimmst.',
  answered: {
    approve: 'Zugestimmt: {{what}}.',
    reject: 'Abgelehnt: {{what}}. Nichts wurde geändert.',
  },
};
{% endraw %}
