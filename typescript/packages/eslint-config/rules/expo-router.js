import { findVariable } from './ast.js';

/** The name that `identifier` has in `expo-router`, or `undefined` when it comes from elsewhere. */
export function expoRouterName(sourceCode, identifier) {
  const definition = findVariable(sourceCode, identifier)?.defs[0];
  if (definition?.type !== 'ImportBinding' || definition.parent.source.value !== 'expo-router') {
    return undefined;
  }
  return definition.node.imported?.name;
}

/** The JSX element name as `Tabs` or `Tabs.Screen`, going by what `expo-router` exports. */
export function expoRouterElement(sourceCode, name) {
  if (name.type === 'JSXIdentifier') return expoRouterName(sourceCode, name);
  if (name.type !== 'JSXMemberExpression' || name.object.type !== 'JSXIdentifier') return undefined;
  const owner = expoRouterName(sourceCode, name.object);
  return owner === undefined ? undefined : `${owner}.${name.property.name}`;
}

/** The expression or literal of a JSX attribute. */
export function attributeValue(element, name) {
  const attribute = element.attributes.find(
    (candidate) => candidate.type === 'JSXAttribute' && candidate.name.name === name,
  );
  return attribute?.value?.type === 'JSXExpressionContainer'
    ? attribute.value.expression
    : attribute?.value;
}
