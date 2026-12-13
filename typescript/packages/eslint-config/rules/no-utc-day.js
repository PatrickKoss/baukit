import { ancestor, findVariable, isCallTo, isFunction, propertyName, some } from './ast.js';

const DAY_LENGTH = 10;
const CUTS = new Set(['slice', 'substring', 'substr']);
const INSTANT = /[a-z](_at|At)$/;

/** The value whose first 10 characters `node` takes. */
function cutValue(node) {
  const { arguments: args = [], callee } = node;
  if (CUTS.has(propertyName(callee))) {
    return args[0]?.value === 0 && args[1]?.value === DAY_LENGTH ? callee.object : undefined;
  }
  if (node.type !== 'MemberExpression' || node.property.value !== 0) return undefined;
  return isCallTo(node.object, 'split') && node.object.arguments[0]?.value === 'T'
    ? node.object.callee.object
    : undefined;
}

/** Names such as `created_at`. A day computed with `toISOString()` is often a UTC day by design. */
const isInstant = (node) => INSTANT.test(node.name ?? propertyName(node));

/** The value of a variable that gets one value, or the node itself. */
function resolved(sourceCode, node) {
  if (node?.type !== 'Identifier') return node;
  const variable = findVariable(sourceCode, node);
  const { type, node: declarator } = variable?.defs[0] ?? {};
  const isWrittenOnce =
    variable?.references.filter((reference) => reference.isWrite()).length === 1;
  return type === 'Variable' && isWrittenOnce && declarator.id.type === 'Identifier'
    ? declarator.init
    : node;
}

/** `new Date().toISOString()`, also through variables. */
function isCurrentInstant(sourceCode, node) {
  const text = resolved(sourceCode, node);
  if (!isCallTo(text, 'toISOString')) return false;
  const date = resolved(sourceCode, text.callee.object);
  return (
    date?.type === 'NewExpression' && date.callee.name === 'Date' && date.arguments.length === 0
  );
}

/** Code that calculates with UTC days needs the UTC day back. */
const isUtcMath = (node) =>
  (node.type === 'Identifier' && /^(UTC|[gs]etUTC\w+)$/.test(node.name)) ||
  (node.type === 'TemplateElement' && /T\d\d:\d\d.*Z$/.test(node.value.raw)) ||
  (node.type === 'Literal' && /^T\d\d:\d\d.*Z$/.test(node.value));

export default {
  meta: {
    type: 'problem',
    docs: { description: 'Disallow the UTC day of an instant as the day of a user' },
    messages: {
      day: 'This is the day in UTC, which is the wrong one for part of the day. Use `civilDateForInstant` or `civilToday` from `@baukit/localization-core`.',
    },
    schema: [
      {
        type: 'object',
        properties: {
          today: {
            type: 'boolean',
            description:
              'Also report the UTC day of `new Date()`. For code that runs on the device of the user.',
          },
        },
        additionalProperties: false,
      },
    ],
  },
  create(context) {
    const { sourceCode } = context;
    const { today = false } = context.options[0] ?? {};
    const isUserDay = (value) => isInstant(value) || (today && isCurrentInstant(sourceCode, value));
    const check = (node) => {
      if (node.parent.type === 'TemplateLiteral') return;
      const value = cutValue(node);
      if (value === undefined || !isUserDay(value)) return;
      const scope = ancestor(node, isFunction) ?? node;
      if (!some(sourceCode, scope, isUtcMath)) context.report({ node, messageId: 'day' });
    };
    return { CallExpression: check, MemberExpression: check };
  },
};
