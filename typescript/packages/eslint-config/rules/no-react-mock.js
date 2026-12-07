import { propertyName } from './ast.js';

const MOCKS = new Set(['doMock', 'mock', 'setMock', 'unstable_mockModule']);
const RUNNERS = new Set(['jest', 'vi']);

export default {
  meta: {
    type: 'problem',
    docs: { description: 'Disallow mocks of `react`' },
    messages: {
      mock: 'A component on a fake React does not behave as it does in the app. Render it with Testing Library.',
    },
    schema: [],
  },
  create: (context) => ({
    CallExpression(node) {
      const { callee, arguments: args } = node;
      if (
        RUNNERS.has(callee.object?.name) &&
        MOCKS.has(propertyName(callee)) &&
        args[0]?.value === 'react'
      ) {
        context.report({ node, messageId: 'mock' });
      }
    },
  }),
};
