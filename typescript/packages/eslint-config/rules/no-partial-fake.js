import { findVariable } from './ast.js';
import { runsInBrowser } from './browser-callback.js';

/** Whether `node` names a global the runtime provides, such as `globalThis` or `AbortSignal`. */
function isRuntimeGlobal(sourceCode, node) {
  if (node.type !== 'Identifier') return false;
  const variable = findVariable(sourceCode, node);
  return variable === undefined || variable.defs.length === 0;
}

export default {
  meta: {
    type: 'problem',
    docs: { description: 'Disallow `as unknown as T` in tests' },
    messages: {
      fake: 'The compiler does not check this value, so the test keeps passing when the type changes. Build a value that has the type, or let the code under test ask for the fields it uses. To pass a value that is invalid on purpose, pass it on a line under `// @ts-expect-error -- reason`.',
    },
    schema: [],
  },
  create: (context) => ({
    TSAsExpression(node) {
      const { expression } = node;
      if (
        expression.type === 'TSAsExpression' &&
        expression.typeAnnotation.type === 'TSUnknownKeyword' &&
        !isRuntimeGlobal(context.sourceCode, expression.expression) &&
        !runsInBrowser(node)
      ) {
        context.report({ node, messageId: 'fake' });
      }
    },
  }),
};
