import { propertyName, unwrap } from './ast.js';

const CODE = /^[a-z0-9]+(_[a-z0-9]+)+$/;
const ERROR_NAME = /^(e|err|error|cause|reason|failure|.*Error)$/;
const EQUALITY = new Set(['===', '!==', '==', '!=']);

const isCode = (node) => typeof node?.value === 'string' && CODE.test(node.value);

const isErrorMessage = (node) => {
  const value = unwrap(node);
  return propertyName(value) === 'message' && ERROR_NAME.test(unwrap(value.object).name);
};

export default {
  meta: {
    type: 'problem',
    docs: { description: 'Disallow error codes in `Error.message`' },
    messages: {
      create:
        'The compiler cannot check a code in the message. Throw a `CodedError` from `@baukit/type-guards`.',
      compare:
        'A reworded message breaks this check. Throw a `CodedError` and test it with `hasErrorCode`, both from `@baukit/type-guards`.',
    },
    schema: [],
  },
  create: (context) => ({
    NewExpression(node) {
      if (node.callee.name === 'Error' && isCode(node.arguments[0])) {
        context.report({ node, messageId: 'create' });
      }
    },
    BinaryExpression(node) {
      if (!EQUALITY.has(node.operator)) return;
      const [text, message] = isErrorMessage(node.left)
        ? [node.right, node.left]
        : [node.left, node.right];
      if (isErrorMessage(message) && typeof text.value === 'string') {
        context.report({ node, messageId: 'compare' });
      }
    },
  }),
};
