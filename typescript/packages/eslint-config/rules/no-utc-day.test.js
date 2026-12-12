import rule from './no-utc-day.js';
import { testRule } from './rule-tester.js';

testRule('no-utc-day', rule, {
  valid: [
    'const day = civilDateForInstant(run.completedAt, zone);',
    'const prefix = run.completedAt.slice(0, 4);',
    'const start = row.period.slice(0, 10);',
    'const name = `export-${data.exportedAt.slice(0, 10)}.json`;',
    'const today = new Date().toISOString().slice(0, 10);',
    'const next = (startedAt) => { const day = startedAt.slice(0, 10); return Date.parse(`${day}T00:00:00Z`); };',
  ],
  invalid: [
    ['const day = run.completedAt.slice(0, 10);', 'day'],
    ['const day = row.created_at?.substring(0, 10);', 'day'],
    ["const day = startedAt.split('T')[0];", 'day'],
  ],
});

testRule(
  'no-utc-day with today',
  rule,
  {
    valid: [
      'const today = civilToday(zone);',
      'const name = `backup-${new Date().toISOString().slice(0, 10)}.json`;',
      'const year = new Date().toISOString().slice(0, 4);',
      'const day = new Date(milliseconds).toISOString().slice(0, 10);',
      'const day = (date) => date.toISOString().slice(0, 10);',
      'const addDays = (day, days) => { const date = new Date(day); date.setUTCDate(date.getUTCDate() + days); return date.toISOString().slice(0, 10); };',
      'const latest = () => { const now = new Date(); now.setUTCDate(now.getUTCDate() - 90); return now.toISOString().slice(0, 10); };',
      'let now = new Date(); now = new Date(start); const day = now.toISOString().slice(0, 10);',
    ],
    invalid: [
      ['const today = new Date().toISOString().slice(0, 10);', 'day'],
      ["const today = new Date().toISOString().split('T')[0];", 'day'],
      ['const iso = new Date().toISOString(); const today = iso.slice(0, 10);', 'day'],
      ['const now = new Date(); const today = now.toISOString().slice(0, 10);', 'day'],
      ['const load = (day = new Date().toISOString().slice(0, 10)) => read(day);', 'day'],
      ['const day = run.completedAt.slice(0, 10);', 'day'],
    ],
  },
  { options: [{ today: true }] },
);
