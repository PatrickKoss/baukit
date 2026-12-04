import { some } from './ast.js';

/** `Record<string, unknown>`, the type `isRecord` narrows to. */
function isUnknownRecord(node) {
  const [key, value] = node?.typeArguments?.params ?? [];
  return (
    node?.typeName?.name === 'Record' &&
    key?.type === 'TSStringKeyword' &&
    value?.type === 'TSUnknownKeyword'
  );
}

const isTypeof = ({ type, operator }) => type === 'UnaryExpression' && operator === 'typeof';

/** A guard that calls another one or compares fields checks more than `isRecord` does. */
const checksMore = ({ type, callee }) =>
  type === 'CallExpression' && callee.object?.name !== 'Array';

export default {
  meta: {
    type: 'problem',
    docs: { description: 'Disallow local copies of `isRecord`' },
    messages: { copy: 'This is a copy of `isRecord`. Import it from `@baukit/type-guards`.' },
    schema: [],
  },
  create(context) {
    const check = (node) => {
      if (!isUnknownRecord(node.returnType?.typeAnnotation.typeAnnotation?.typeAnnotation)) return;
      if (
        some(context.sourceCode, node.body, isTypeof) &&
        !some(context.sourceCode, node.body, checksMore)
      ) {
        context.report({ node, messageId: 'copy' });
      }
    };
    return {
      ArrowFunctionExpression: check,
      FunctionDeclaration: check,
      FunctionExpression: check,
    };
  },
};
