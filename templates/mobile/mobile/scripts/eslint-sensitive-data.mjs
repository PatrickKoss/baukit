import { readFileSync } from 'node:fs';
import { relative } from 'node:path';

/** Name fragments that mark a secret wherever they appear in an identifier. */
export const SECRET_FRAGMENTS = [
  'token',
  'password',
  'passwd',
  'secret',
  'credential',
  'authorization',
  'cookie',
  'apikey',
  'privatekey',
];
const LOG_METHODS = new Set(['log', 'info', 'warn', 'error', 'debug', 'trace', 'capture', 'track']);
const ERROR_REPORT_METHODS = new Set(['captureError', 'captureException', 'captureMessage']);
const LOG_OBJECT = /^(?:log|.*(?:logger|telemetry|analytics|posthog))$/iu;
const ERROR_OBJECT = /^(?:e|err|.*error|cause)$/iu;
const ASYNC_STORAGE_MODULE = '@react-native-async-storage/async-storage';
const CREDENTIAL_FILE = /auth|credential|secret|session|sign-?in|token/iu;
const ASYNC_STORAGE_WRITES = new Set(['setItem', 'mergeItem', 'multiSet', 'multiMerge']);
const COLUMN_LINE = /^\s*([A-Za-z_][A-Za-z0-9_]*)\s*=\s*\{[^}]*\bpersonal\s*=\s*true\b/u;
const COLUMNS_SECTION = /^\s*\[tables\.[^\]]+\.columns\]\s*$/u;
const COLUMN_SECTION = /^\s*\[tables\.[^.\]]+\.columns\.([A-Za-z0-9_]+)\]\s*$/u;
const PERSONAL_LINE = /^\s*personal\s*=\s*true\b/u;
const SECTION = /^\s*\[/u;
const SKIPPED_KEYS = new Set(['parent', 'loc', 'range']);

function normalize(name) {
  return name.replaceAll(/[_-]/gu, '').toLowerCase();
}

/** Column names classed `personal = true` in a `data-inventory.toml`, as inline tables or as one section per column. */
export function personalFields(inventoryToml) {
  const fields = new Set();
  let inColumns = false;
  let sectionColumn;
  for (const line of inventoryToml.split('\n')) {
    if (SECTION.test(line)) {
      inColumns = COLUMNS_SECTION.test(line);
      sectionColumn = COLUMN_SECTION.exec(line)?.[1];
    } else if (inColumns) {
      const column = COLUMN_LINE.exec(line)?.[1];
      if (column !== undefined) fields.add(column);
    } else if (sectionColumn !== undefined && PERSONAL_LINE.test(line)) {
      fields.add(sectionColumn);
    }
  }
  return [...fields].sort();
}

/** Reads the product inventory, or returns no fields when the product has none. */
export function readPersonalFields(path) {
  try {
    return personalFields(readFileSync(path, 'utf8'));
  } catch (error) {
    if (error.code === 'ENOENT') return [];
    throw error;
  }
}

function isSecretName(name) {
  const normalized = normalize(name);
  return SECRET_FRAGMENTS.some((fragment) => normalized.includes(fragment));
}

function namesIn(node, { withStrings }) {
  if (node === null || typeof node !== 'object') return [];
  switch (node.type) {
    case 'Identifier':
      return [node.name];
    case 'Literal':
      return withStrings && typeof node.value === 'string' ? [node.value] : [];
    case 'TemplateElement':
      return withStrings ? [node.value.cooked ?? ''] : [];
    case 'MemberExpression':
      return [
        ...namesIn(node.object, { withStrings }),
        ...(node.computed ? namesIn(node.property, { withStrings }) : propertyNames(node)),
      ];
    case 'Property':
      return namesInProperty(node, { withStrings });
    default:
      return childNodes(node).flatMap((child) => namesIn(child, { withStrings }));
  }
}

/** A constant value, as in `capture({ name: "item_saved" })`, carries no user data. */
function namesInProperty({ computed, key, value }, { withStrings }) {
  if (!withStrings && value.type === 'Literal') return [];
  return [
    ...(computed ? [] : namesIn(key, { withStrings: true })),
    ...namesIn(value, { withStrings }),
  ];
}

/** `error.name` is the error class, not a person's name. */
function propertyNames({ object, property }) {
  const isErrorClass =
    property.name === 'name' && object.type === 'Identifier' && ERROR_OBJECT.test(object.name);
  return isErrorClass ? [] : [property.name];
}

function childNodes(node) {
  return Object.entries(node)
    .filter(([key]) => !SKIPPED_KEYS.has(key) && !key.startsWith('type'))
    .flatMap(([, value]) => (Array.isArray(value) ? value : [value]))
    .filter(
      (value) => value !== null && typeof value === 'object' && typeof value.type === 'string',
    );
}

function calleeParts(node) {
  const callee = node.callee;
  if (
    callee.type !== 'MemberExpression' ||
    callee.computed ||
    callee.property.type !== 'Identifier'
  )
    return null;
  const object = callee.object.type === 'MemberExpression' ? callee.object.property : callee.object;
  return { object: object.name ?? '', method: callee.property.name };
}

function isLogCall({ object, method }) {
  return (
    object === 'console' ||
    ERROR_REPORT_METHODS.has(method) ||
    (LOG_OBJECT.test(object) && LOG_METHODS.has(method))
  );
}

const noSensitiveLog = {
  meta: {
    type: 'problem',
    docs: {
      description:
        'Keep tokens, passwords and inventory personal fields out of logs, telemetry and analytics.',
    },
    schema: [
      {
        type: 'object',
        properties: { personalFields: { type: 'array', items: { type: 'string' } } },
        additionalProperties: false,
      },
    ],
    messages: {
      sensitive:
        "'{% raw %}{{name}}{% endraw %}' is a secret or an inventory personal field; do not pass it to a log, telemetry or analytics call.",
    },
  },
  create(context) {
    const personal = new Set((context.options[0]?.personalFields ?? []).map(normalize));
    const isSensitive = (name) => isSecretName(name) || personal.has(normalize(name));
    return {
      CallExpression(node) {
        const parts = calleeParts(node);
        if (parts === null || !isLogCall(parts)) return;
        const name = node.arguments
          .flatMap((argument) => namesIn(argument, { withStrings: false }))
          .find(isSensitive);
        if (name !== undefined) context.report({ node, messageId: 'sensitive', data: { name } });
      },
    };
  },
};

const noAsyncStorageSecret = {
  meta: {
    type: 'problem',
    docs: { description: 'Keep secrets in expo-secure-store, never in AsyncStorage.' },
    schema: [],
    messages: {
      secret: "'{% raw %}{{name}}{% endraw %}' looks like a secret; store it with expo-secure-store, not AsyncStorage.",
      credentialFile:
        'This file handles credentials; store them with expo-secure-store, not AsyncStorage.',
    },
  },
  create(context) {
    const storages = new Set(['AsyncStorage']);
    return {
      ImportDeclaration(node) {
        if (node.source.value !== ASYNC_STORAGE_MODULE) return;
        for (const specifier of node.specifiers) storages.add(specifier.local.name);
        if (CREDENTIAL_FILE.test(relative(context.cwd, context.filename))) {
          context.report({ node, messageId: 'credentialFile' });
        }
      },
      CallExpression(node) {
        const parts = calleeParts(node);
        if (
          parts === null ||
          !storages.has(parts.object) ||
          !ASYNC_STORAGE_WRITES.has(parts.method)
        )
          return;
        const name = node.arguments
          .flatMap((argument) => namesIn(argument, { withStrings: true }))
          .find(isSecretName);
        if (name !== undefined) context.report({ node, messageId: 'secret', data: { name } });
      },
    };
  },
};

export default {
  meta: { name: 'sensitive-data' },
  rules: { 'no-sensitive-log': noSensitiveLog, 'no-async-storage-secret': noAsyncStorageSecret },
};
