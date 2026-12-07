import { isCallTo, propertyName, unwrap } from './ast.js';
import { runsInBrowser } from './browser-callback.js';

const isJsonCall = (node, method) =>
  isCallTo(node, method) &&
  propertyName(node.callee) === method &&
  node.callee.object.name === 'JSON';

/** `JSON.parse(JSON.stringify(value))` copies a value whose type is known. */
const copies = ({ arguments: [text] }) => isJsonCall(text, 'stringify');

export default {
  meta: {
    type: 'problem',
    docs: { description: 'Disallow a type assertion on parsed JSON in tests' },
    messages: {
      fixture:
        'Nothing checks that the JSON has this type. Use `parseJson` from `@baukit/type-guards`.',
    },
    schema: [],
  },
  create: (context) => ({
    TSAsExpression(node) {
      const { expression, typeAnnotation } = node;
      const parsed = unwrap(expression);
      if (
        typeAnnotation.type !== 'TSUnknownKeyword' &&
        isJsonCall(parsed, 'parse') &&
        !copies(parsed) &&
        !runsInBrowser(node)
      ) {
        context.report({ node, messageId: 'fixture' });
      }
    },
  }),
};
