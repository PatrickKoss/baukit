import ts from 'typescript';
import { ancestor, findVariable, propertyName, unwrap } from './ast.js';
import { typeInformation } from './type-information.js';

const RANGES = ['formatRange', 'formatRangeToParts'];

/** The globals and members that Hermes 250829098.0.17 lacks, by the interface or namespace in the TypeScript library. */
const MISSING_GLOBALS = new Set(['FinalizationRegistry', 'SharedArrayBuffer', 'Temporal']);
const MISSING_MEMBERS = new Map(
  Object.entries({
    AbortSignal: ['throwIfAborted'],
    Array: ['toSorted'],
    ArrayConstructor: ['fromAsync'],
    DateTimeFormat: RANGES,
    Intl: [
      'DisplayNames',
      'DurationFormat',
      'ListFormat',
      'Locale',
      'PluralRules',
      'RelativeTimeFormat',
      'Segmenter',
      'supportedValuesOf',
    ],
    IteratorObject: [
      'drop',
      'every',
      'filter',
      'find',
      'flatMap',
      'forEach',
      'map',
      'reduce',
      'some',
      'take',
      'toArray',
    ],
    MapConstructor: ['groupBy'],
    NumberFormat: RANGES,
    ObjectConstructor: ['groupBy'],
    ReadonlyArray: ['toSorted'],
    Uint8Array: ['setFromBase64', 'setFromHex', 'toBase64', 'toHex'],
    Uint8ArrayConstructor: ['fromBase64', 'fromHex'],
  }).map(([owner, names]) => [owner, new Set(names)]),
);
const NAMES = new Set([...MISSING_MEMBERS.values()].flatMap((names) => [...names]));

const isOwner = (node) => ts.isInterfaceDeclaration(node) || ts.isModuleDeclaration(node);

/** The interface or namespace that holds a declaration. */
function ownerName(declaration) {
  let owner = declaration.parent;
  while (owner !== undefined && !isOwner(owner)) owner = owner.parent;
  return owner?.name.text;
}

const isUsed = ({ parent }, node) =>
  (parent.type === 'CallExpression' || parent.type === 'NewExpression') &&
  parent.callee === node &&
  parent.optional !== true;

/** Whether the node sits in a `try` block with a `catch`, the fallback for a constructor that throws. */
const hasCatch = (node) =>
  ancestor(node, (block) => {
    const { parent } = block;
    return parent?.type === 'TryStatement' && parent.block === block && parent.handler !== null;
  }) !== undefined;

export default {
  meta: {
    type: 'problem',
    docs: {
      description: 'Disallow JavaScript APIs that the Hermes engine of the Expo SDK lacks',
      requiresTypeChecking: true,
    },
    messages: {
      missing:
        'Hermes has no `{{api}}`, so this throws on a device and passes in Jest. Use another API, or test for it and fall back.',
    },
    schema: [],
  },
  create(context) {
    const { sourceCode } = context;
    const { declarationsOf, program } = typeInformation(context, 'no-missing-hermes-api');
    const uses = [];
    const tested = new Set();

    const missingOwner = (node) =>
      declarationsOf(node.property)
        .filter((declaration) => program.isSourceFileDefaultLibrary(declaration.getSourceFile()))
        .map(ownerName)
        .find((owner) => MISSING_MEMBERS.get(owner)?.has(propertyName(node)));

    return {
      BinaryExpression(node) {
        if (node.operator === 'in') tested.add(unwrap(node.left).value);
      },
      'CallExpression, NewExpression'(node) {
        const callee = unwrap(node.callee);
        if (callee.type !== 'Identifier' || !MISSING_GLOBALS.has(callee.name)) return;
        if ((findVariable(sourceCode, callee)?.defs.length ?? 0) > 0) return;
        uses.push({ node, name: callee.name, api: callee.name });
      },
      Identifier(node) {
        if (node.parent.operator === 'typeof') tested.add(node.name);
      },
      MemberExpression(node) {
        const name = propertyName(node);
        if (!NAMES.has(name)) return;
        if (!isUsed(node, node)) {
          tested.add(name);
          return;
        }
        const owner = missingOwner(node);
        if (owner === undefined || (owner === 'Intl' && hasCatch(node))) return;
        uses.push({ node: node.parent, name, api: `${owner.replace('Constructor', '')}.${name}` });
      },
      'Program:exit'() {
        for (const { node, name, api } of uses) {
          if (!tested.has(name)) context.report({ node, messageId: 'missing', data: { api } });
        }
      },
    };
  },
};
