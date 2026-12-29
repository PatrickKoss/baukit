{% raw %}export const englishAskFirst = {
  title: 'Ask me first',
  help: 'If you tick one, nothing happens when it is used until you approve it under "Questions for you" on this page.',
  tokenHelp: 'Leave it off for a program that cannot wait for you.',
  choice: 'Ask me first: {{permission}}',
  set: 'Asks you first: {{permissions}}',
};

export const germanAskFirst: typeof englishAskFirst = {
  title: 'Mich erst fragen',
  help: 'Wenn du hier etwas ankreuzt, passiert bei jeder Nutzung erst etwas, nachdem du unter "Fragen an dich" auf dieser Seite zugestimmt hast.',
  tokenHelp: 'Lass es aus, wenn das Programm nicht auf dich warten kann.',
  choice: 'Mich erst fragen: {{permission}}',
  set: 'Fragt dich zuerst: {{permissions}}',
};
{% endraw %}