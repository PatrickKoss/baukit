import { runsInBrowser } from './browser-callback.js';

export default {
  meta: {
    type: 'problem',
    docs: { description: 'Disallow `as unknown as T` in tests' },
    messages: {
      fake: 'The compiler does not check this value, so the test keeps passing when the type changes. Build a value that has the type, or let the code under test ask for the fields it uses.',
    },
    schema: [],
  },
  create: (context) => ({
    TSAsExpression(node) {
      const { expression } = node;
      if (
        expression.type === 'TSAsExpression' &&
        expression.typeAnnotation.type === 'TSUnknownKeyword' &&
        !runsInBrowser(node)
      ) {
        context.report({ node, messageId: 'fake' });
      }
    },
  }),
};
