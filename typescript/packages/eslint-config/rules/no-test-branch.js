import { propertyName, unwrap } from './ast.js';

const MODES = new Set(['MODE', 'NODE_ENV']);

const isMode = (node) => MODES.has(propertyName(unwrap(node)));
const isTest = (node) => node.type === 'Literal' && node.value === 'test';

/** A check that only throws in tests makes them stricter and skips no code. */
const onlyThrows = ({ type, test, consequent }, node) => {
  if (type !== 'IfStatement' || test !== node) return false;
  const statement = consequent.type === 'BlockStatement' ? consequent.body[0] : consequent;
  return statement?.type === 'ThrowStatement';
};

export default {
  meta: {
    type: 'problem',
    docs: { description: 'Disallow production code that behaves differently in tests' },
    messages: {
      test: 'Tests do not run the code that ships when it checks for them. Pass the part that differs in as an argument, and let the test pass its own.',
    },
    schema: [],
  },
  create: (context) => ({
    BinaryExpression(node) {
      const { left, right } = node;
      if (onlyThrows(node.parent, node)) return;
      if ((isMode(left) && isTest(right)) || (isTest(left) && isMode(right))) {
        context.report({ node, messageId: 'test' });
      }
    },
  }),
};
