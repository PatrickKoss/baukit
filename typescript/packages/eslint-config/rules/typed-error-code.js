import { isCallTo, propertyName, unwrap } from './ast.js';

const CODE = /^[a-z0-9]+(_[a-z0-9]+)+$/;
const DOTTED_CODE = /^[a-z0-9_]+(\.[a-z0-9_]+)*$/;
const ERROR_NAME = /^(e|err|error|cause|reason|failure|.*Error)$/;
const EQUALITY = new Set(['===', '!==', '==', '!=']);

const isCode = (node) => typeof node?.value === 'string' && CODE.test(node.value);

const isComparedCode = (node) =>
  typeof node?.value === 'string' && node.value.includes('_') && DOTTED_CODE.test(node.value);

/** `Object.assign(new Error(code), { code })` already carries the code as a field. */
const hasCodeField = (node) =>
  isCallTo(node.parent, 'assign') &&
  node.parent.arguments[0] === node &&
  node.parent.arguments.some(
    (argument) =>
      argument.type === 'ObjectExpression' &&
      argument.properties.some((property) => propertyKey(property) === 'code'),
  );

const propertyKey = (property) => property.key?.name ?? property.key?.value;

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
      if (node.callee.name === 'Error' && isCode(node.arguments[0]) && !hasCodeField(node)) {
        context.report({ node, messageId: 'create' });
      }
    },
    BinaryExpression(node) {
      if (!EQUALITY.has(node.operator)) return;
      const [text, message] = isErrorMessage(node.left)
        ? [node.right, node.left]
        : [node.left, node.right];
      if (isErrorMessage(message) && isComparedCode(text)) {
        context.report({ node, messageId: 'compare' });
      }
    },
  }),
};
