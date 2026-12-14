import { findVariable, propertyName } from './ast.js';

export const SECURE_STORE = 'expo-secure-store';

/** The import of `expo-secure-store` behind `identifier`, as `{ namespace }` or `{ name }`. */
export function secureStoreImport(sourceCode, identifier) {
  const definition = findVariable(sourceCode, identifier)?.defs[0];
  if (definition?.type !== 'ImportBinding' || definition.parent.source.value !== SECURE_STORE) {
    return {};
  }
  const { node } = definition;
  return node.type === 'ImportSpecifier' ? { name: node.imported.name } : { namespace: true };
}

/** Whether `callee` is one of the functions `names` of `expo-secure-store`. */
export function isSecureStoreFunction(sourceCode, callee, names) {
  if (callee.type === 'Identifier') return names.has(secureStoreImport(sourceCode, callee).name);
  return (
    names.has(propertyName(callee)) &&
    callee.object.type === 'Identifier' &&
    secureStoreImport(sourceCode, callee.object).namespace === true
  );
}
