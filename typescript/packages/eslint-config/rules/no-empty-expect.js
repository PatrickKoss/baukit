export default {
  meta: {
    type: 'problem',
    docs: { description: 'Disallow `expect` calls without a matcher' },
    messages: { empty: '`expect` without a matcher checks nothing. Add one, such as `toBe`.' },
    schema: [],
  },
  create: (context) => ({
    ExpressionStatement({ expression }) {
      const call = expression.type === 'AwaitExpression' ? expression.argument : expression;
      if (call.type === 'CallExpression' && call.callee.name === 'expect') {
        context.report({ node: call, messageId: 'empty' });
      }
    },
  }),
};
