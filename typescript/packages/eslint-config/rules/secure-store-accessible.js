import { constantValue, unwrap } from './ast.js';
import { isSecureStoreFunction, secureStoreImport } from './secure-store.js';

const OPTION = 'keychainAccessible';
const WRITES = new Set(['setItem', 'setItemAsync']);
const HANDS_OVER = new Set(['ArrayExpression', 'CallExpression', 'NewExpression', 'Property']);

/** Whether the options can name the option. Options that another function or module gives can. */
function canNameOption(sourceCode, node) {
  const value = unwrap(node);
  if (value === undefined) return false;
  if (value.type === 'Identifier') {
    if (value.name === 'undefined') return false;
    const constant = constantValue(sourceCode, value);
    return constant === undefined || canNameOption(sourceCode, constant);
  }
  if (value.type !== 'ObjectExpression') return true;
  return value.properties.some((property) =>
    property.type === 'SpreadElement'
      ? canNameOption(sourceCode, property.argument)
      : (property.key.name ?? property.key.value) === OPTION,
  );
}

export default {
  meta: {
    type: 'problem',
    docs: { description: 'Require `keychainAccessible` on every SecureStore write' },
    messages: {
      write:
        'Without `keychainAccessible` an encrypted iOS backup carries this item to another device. Pass `{ keychainAccessible: SecureStore.WHEN_UNLOCKED_THIS_DEVICE_ONLY }`, or the value this item needs.',
      module:
        'Code that gets the whole SecureStore module writes without `keychainAccessible`. Pass an object whose `setItemAsync` sets it.',
    },
    schema: [],
  },
  create(context) {
    const { sourceCode } = context;
    return {
      CallExpression(node) {
        if (
          isSecureStoreFunction(sourceCode, node.callee, WRITES) &&
          !canNameOption(sourceCode, node.arguments[2])
        ) {
          context.report({ node, messageId: 'write' });
        }
      },
      Identifier(node) {
        if (HANDS_OVER.has(node.parent.type) && secureStoreImport(sourceCode, node).namespace) {
          context.report({ node, messageId: 'module' });
        }
      },
    };
  },
};
