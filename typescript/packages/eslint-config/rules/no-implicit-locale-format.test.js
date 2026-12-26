import rule from './no-implicit-locale-format.js';
import { testRule } from './rule-tester.js';

testRule('no-implicit-locale-format', rule, {
  valid: [
    'date.toLocaleDateString(locale);',
    'date.toLocaleTimeString(locale, { hour: "2-digit" });',
    'amount.toLocaleString(locale);',
    'new Intl.DateTimeFormat(locale, { dateStyle: "medium" });',
    'new Intl.NumberFormat(locale, { style: "currency", currency: "EUR" });',
    'new Intl.RelativeTimeFormat(locale);',
    'new Intl.DateTimeFormat("en-CA", { timeZone });',
    'new Intl.DateTimeFormat("en", { timeZone });',
  ],
  invalid: [
    ['date.toLocaleDateString();', 'implicitLocale'],
    ['date.toLocaleTimeString();', 'implicitLocale'],
    ['amount.toLocaleString();', 'implicitLocale'],
    ['date.toLocaleDateString(undefined, { dateStyle: "short" });', 'implicitLocale'],
    ['amount.toLocaleString(void 0);', 'implicitLocale'],
    ['new Intl.DateTimeFormat("en-US", { dateStyle: "medium" });', 'hardcodedLocale'],
    ['new Intl.NumberFormat("en-GB", { maximumFractionDigits: 2 });', 'hardcodedLocale'],
    ['new Intl.RelativeTimeFormat("en-US");', 'hardcodedLocale'],
    ['Intl.DateTimeFormat("en-US");', 'hardcodedLocale'],
  ],
});

testRule(
  'no-implicit-locale-format (options)',
  rule,
  {
    valid: ['new Intl.DateTimeFormat("en-US");'],
    invalid: [['new Intl.NumberFormat("en-GB");', 'hardcodedLocale']],
  },
  { options: [{ allowedLocales: ['en-US'] }] },
);
