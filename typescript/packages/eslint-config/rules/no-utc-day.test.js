import rule from './no-utc-day.js';
import { testRule } from './rule-tester.js';

testRule('no-utc-day', rule, {
  valid: [
    'const day = civilDateForInstant(run.completedAt, zone);',
    'const prefix = run.completedAt.slice(0, 4);',
    'const start = row.period.slice(0, 10);',
    'const name = `export-${data.exportedAt.slice(0, 10)}.json`;',
    'const next = (startedAt) => { const day = startedAt.slice(0, 10); return Date.parse(`${day}T00:00:00Z`); };',
  ],
  invalid: [
    ['const day = run.completedAt.slice(0, 10);', 'day'],
    ['const day = row.created_at?.substring(0, 10);', 'day'],
    ["const day = startedAt.split('T')[0];", 'day'],
  ],
});
