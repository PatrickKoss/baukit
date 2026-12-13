import { findVariable, propertyName, unwrap } from './ast.js';

const MODULE = 'expo-secure-store';
const OPTION = 'keychainAccessible';
const WRITES = new Set(['setItem', 'setItemAsync']);
const HANDS_OVER = new Set(['ArrayExpression', 'CallExpression', 'NewExpression', 'Property']);

/** The import of `expo-secure-store` behind `identifier`, as `{ namespace }` or `{ name }`. */
function secureStoreImport(sourceCode, identifier) {
  const definition = findVariable(sourceCode, identifier)?.defs[0];
  if (definition?.type !== 'ImportBinding' || definition.parent.source.value !== MODULE) return {};
  const { node } = definition;
  return node.type === 'ImportSpecifier' ? { name: node.imported.name } : { namespace: true };
}

/** The value of a `const`, or `undefined` for a parameter, an import or a variable that can change. */
function constantValue(sourceCode, identifier) {
  const definition = findVariable(sourceCode, identifier)?.defs[0];
  return definition?.type === 'Variable' && definition.parent.kind === 'const'
    ? unwrap(definition.node.init)
    : undefined;
}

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
    const isWrite = (callee) =>
      callee.type === 'Identifier'
        ? WRITES.has(secureStoreImport(sourceCode, callee).name)
        : WRITES.has(propertyName(callee)) &&
          callee.object.type === 'Identifier' &&
          secureStoreImport(sourceCode, callee.object).namespace === true;
    return {
      CallExpression(node) {
        if (isWrite(node.callee) && !canNameOption(sourceCode, node.arguments[2])) {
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
