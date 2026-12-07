import { isFunction, isNullish, isStateUpdate, propertyName, some, unwrap } from './ast.js';

const usesParameter = (sourceCode, node) =>
  sourceCode
    .getDeclaredVariables(node)
    .some((variable) => variable.references.some((reference) => reference.isRead()));

const returnsNothing = ({ body }) =>
  body.type === 'BlockStatement' ? body.body.length === 0 : isNullish(body);

/**
 * A promise in a variable has another owner, who sees the failure. React Query keeps the failure of
 * `mutateAsync` in the mutation.
 */
const isKeptElsewhere = (promise) =>
  promise.type !== 'CallExpression' || propertyName(promise.callee) === 'mutateAsync';

export default {
  meta: {
    type: 'problem',
    docs: { description: 'Disallow failure handling that drops the error' },
    messages: {
      state:
        'The error is lost after this state change. Use `useAsyncAction` from `@baukit/async/react`, which keeps it, or read the caught error: choose the user message from it, such as with `hasErrorCode` from `@baukit/type-guards`, or report it to telemetry. A fixed message without the error does not count.',
      ignored:
        'This hides every failure. Use `ignoreFailure(promise, reason)` from `@baukit/async`, or handle the error.',
    },
    schema: [],
  },
  create(context) {
    const { sourceCode } = context;
    return {
      CatchClause(node) {
        if (usesParameter(sourceCode, node)) return;
        if (some(sourceCode, node.body, isStateUpdate, isFunction)) {
          context.report({ node, messageId: 'state' });
        }
      },
      CallExpression(node) {
        const [handler] = node.arguments;
        if (propertyName(node.callee) !== 'catch' || !isFunction(handler)) return;
        if (isKeptElsewhere(unwrap(node.callee.object))) return;
        if (returnsNothing(handler)) context.report({ node: handler, messageId: 'ignored' });
      },
    };
  },
};
