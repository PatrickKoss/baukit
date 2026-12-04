import { propertyName } from './ast.js';

const PARSERS = new Set(['Number', 'parseFloat', 'parseInt']);

const isParse = ({ type, callee }) =>
  type === 'CallExpression' && PARSERS.has(callee.name ?? propertyName(callee));

/** `Math.max(1, Number(x) || 1)` turns a 0 into 1 anyway. */
const isClamped = ({ parent, right }) =>
  propertyName(parent.callee) === 'max' &&
  parent.arguments.some(({ value }) => value === right.value);

export default {
  meta: {
    type: 'problem',
    docs: { description: 'Disallow `||` after parsing a number' },
    messages: {
      zero: '`||` also replaces a 0. Parse first, then replace the value only when `Number.isNaN` or `!Number.isFinite` says so.',
    },
    schema: [],
  },
  create: (context) => ({
    'LogicalExpression[operator="||"]'(node) {
      if (!isParse(node.left) || node.right.value === 0 || isClamped(node)) return;
      context.report({ node, messageId: 'zero' });
    },
  }),
};
