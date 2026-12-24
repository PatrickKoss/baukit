import { findVariable, propertyName } from './ast.js';

const GLOBAL_OBJECTS = new Set(['global', 'globalThis', 'self', 'window']);
/** What `uuid` exports that needs no random bytes. */
const DETERMINISTIC = new Set([
  'MAX',
  'NIL',
  'parse',
  'stringify',
  'v3',
  'v5',
  'validate',
  'version',
]);

/** The reads of a global in values. A type such as `typeof crypto` runs nowhere. */
function globalReads({ scopeManager }, name) {
  const { set, through } = scopeManager.globalScope;
  const variable = set.get(name);
  const known = variable?.defs.length === 0 ? variable.references : [];
  return [...known, ...through.filter(({ identifier }) => identifier.name === name)]
    .map(({ identifier }) => identifier)
    .filter(({ parent }) => parent.type !== 'TSTypeQuery');
}

const needsRandom = ({ type, imported, importKind }) =>
  importKind !== 'type' &&
  !(type === 'ImportSpecifier' && DETERMINISTIC.has(imported.name ?? imported.value));

export default {
  meta: {
    type: 'problem',
    docs: {
      description:
        'Disallow the global `crypto` and random `uuid` functions, which Hermes cannot run',
    },
    messages: {
      crypto:
        'React Native has no global `crypto`, so this throws on a device and passes in Jest. Use `expo-crypto`, or test for it and fall back.',
      uuid: '`uuid` needs the global `crypto`, which React Native lacks, so it throws on a device and passes in Jest. Use `randomUUID` from `expo-crypto`.',
    },
    schema: [],
  },
  create(context) {
    const { sourceCode } = context;
    const uses = [];
    let isTested = false;

    const isGlobal = (node) => (findVariable(sourceCode, node)?.defs.length ?? 0) === 0;

    return {
      ImportDeclaration(node) {
        if (node.source.value !== 'uuid' || node.importKind === 'type') return;
        if (node.specifiers.some(needsRandom)) context.report({ node, messageId: 'uuid' });
      },
      BinaryExpression({ operator, left }) {
        if (operator === 'in' && left.value === 'crypto') isTested = true;
      },
      MemberExpression(node) {
        const { object, parent } = node;
        if (propertyName(node) !== 'crypto') return;
        if (object.type !== 'Identifier' || !GLOBAL_OBJECTS.has(object.name)) return;
        if (!isGlobal(object)) return;
        if (parent.type === 'MemberExpression' && parent.object === node && !parent.optional) {
          uses.push(node);
        } else {
          isTested = true;
        }
      },
      'Program:exit'() {
        const reads = globalReads(sourceCode, 'crypto');
        if (isTested || reads.some(({ parent }) => parent.operator === 'typeof')) return;
        for (const node of [...uses, ...reads]) context.report({ node, messageId: 'crypto' });
      },
    };
  },
};
