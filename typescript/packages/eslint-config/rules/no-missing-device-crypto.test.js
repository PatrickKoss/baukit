import rule from './no-missing-device-crypto.js';
import { testRule } from './rule-tester.js';

testRule('no-missing-device-crypto', rule, {
  valid: [
    "import * as Crypto from 'expo-crypto'; Crypto.randomUUID();",
    "import { randomUUID } from 'expo-crypto'; randomUUID();",
    "import crypto from 'expo-crypto'; crypto.randomUUID();",
    "import { v5, validate as isUuid } from 'uuid'; v5('a', v5.URL); isUuid('a');",
    "import type { UUIDTypes } from 'uuid'; let id: UUIDTypes;",
    "const id = typeof crypto === 'undefined' ? fallback() : crypto.randomUUID();",
    "const bytes = 'crypto' in globalThis ? globalThis.crypto.getRandomValues(new Uint8Array(1)) : [];",
    'globalThis.crypto?.randomUUID();',
    'const api = globalThis.crypto; api?.randomUUID();',
    'function id(crypto: Crypto) { return crypto.randomUUID(); }',
    'const tools = { crypto: 1 }; tools.crypto.toString();',
    'const runtime: { readonly crypto?: Crypto } = globalThis; runtime.crypto?.randomUUID();',
    'type Api = typeof crypto; type Mine = typeof globalThis.crypto;',
  ],
  invalid: [
    ["import { v4 } from 'uuid'; v4();", 'uuid'],
    ["import { v7 as uuid, validate } from 'uuid'; uuid(); validate('a');", 'uuid'],
    ["import * as uuid from 'uuid'; uuid.v4();", 'uuid'],
    ['crypto.randomUUID();', 'crypto'],
    ['const factory = () => globalThis.crypto.randomUUID();', 'crypto'],
    ['window.crypto.getRandomValues(new Uint8Array(1)); crypto.subtle;', 'crypto', 'crypto'],
    ['const tools = { crypto };', 'crypto'],
    ['createStore(crypto);', 'crypto'],
  ],
});
