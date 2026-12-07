import { ancestor, isFunction, isStateUpdate, some } from './ast.js';

const returnsValue = (node) => node.type === 'ReturnStatement' && node.argument !== null;

const setsFlag = (value) => (node) =>
  isStateUpdate(node) && node.arguments.length === 1 && node.arguments[0].value === value;

export default {
  meta: {
    type: 'suggestion',
    docs: { description: 'Disallow a hand-written busy flag around `try` and `finally`' },
    messages: {
      busyFlag:
        'Use `useAsyncAction` from `@baukit/async/react`, or `useMutation` in apps with React Query. Both track the pending run.',
    },
    schema: [],
  },
  create(context) {
    const { sourceCode } = context;
    return {
      'TryStatement[finalizer]'(node) {
        const cleared = [];
        some(
          sourceCode,
          node.finalizer,
          (child) => {
            if (setsFlag(false)(child)) cleared.push(child.callee.name);
            return false;
          },
          isFunction,
        );
        const body = ancestor(node, isFunction);
        const raises = (child) => setsFlag(true)(child) && cleared.includes(child.callee.name);
        if (body === undefined || some(sourceCode, body.body, returnsValue, isFunction)) return;
        if (some(sourceCode, body, raises)) {
          context.report({ node, messageId: 'busyFlag' });
        }
      },
    };
  },
};
