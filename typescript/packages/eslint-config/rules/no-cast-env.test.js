import rule from './no-cast-env.js';
import { testRule } from './rule-tester.js';

testRule('no-cast-env', rule, {
  valid: [
    'const key = process.env.EXPO_PUBLIC_KEY;',
    'const key = process.env["EXPO_PUBLIC_KEY"];',
    'const key = process.env?.EXPO_PUBLIC_KEY;',
    'const key = process.env.EXPO_PUBLIC_KEY as string;',
    'const path = (process.env as Env).PATH;',
    'const key = (config.env as Env).EXPO_PUBLIC_KEY;',
  ],
  invalid: [
    ['const key = (process.env as Env).EXPO_PUBLIC_KEY;', 'cast'],
    ['const key = (process.env as Env)["EXPO_PUBLIC_KEY"];', 'cast'],
    ['const key = (process.env satisfies Env).EXPO_PUBLIC_KEY;', 'cast'],
    ['const key = process.env!.EXPO_PUBLIC_KEY;', 'cast'],
    ['const key = (process as Process).env.EXPO_PUBLIC_KEY;', 'cast'],
  ],
});
