import { ancestor, isCallTo, isFunction, propertyName, some } from './ast.js';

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
    schema: [],
  },
  create(context) {
    const check = (node) => {
      if (node.parent.type === 'TemplateLiteral') return;
      const value = cutValue(node);
      if (value === undefined || !isInstant(value)) return;
      const scope = ancestor(node, isFunction) ?? node;
      if (!some(context.sourceCode, scope, isUtcMath)) context.report({ node, messageId: 'day' });
    };
    return { CallExpression: check, MemberExpression: check };
  },
};
