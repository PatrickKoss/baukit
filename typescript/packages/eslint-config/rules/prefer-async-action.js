import { ancestor, isFunction, isStateUpdate, some } from './ast.js';

const setsFlag = (value) => (node) =>
  isStateUpdate(node) && node.arguments.length === 1 && node.arguments[0].value === value;

export default {
  meta: {
    type: 'suggestion',
    docs: { description: 'Disallow a hand-written busy flag around `try` and `finally`' },
    messages: {
      busyFlag:
        'Use `useAsyncAction` from `@baukit/async/react`: `run`, or `runAsync` when the caller needs the outcome. In apps with React Query, use `useMutation` with `mutateAsync`. Both track the pending run.',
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
        if (body !== undefined && some(sourceCode, body, raises)) {
          context.report({ node, messageId: 'busyFlag' });
        }
      },
    };
  },
};
