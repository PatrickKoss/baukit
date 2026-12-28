import { findVariable } from './ast.js';

const DEFAULT_COPY_PROPS = [
  'label',
  'accessibilityLabel',
  'accessibilityHint',
  'placeholder',
  'title',
  'headerTitle',
  'aria-label',
  'aria-description',
  'alt',
];

const TRANSPARENT_TYPES = new Set([
  'TSAsExpression',
  'TSSatisfiesExpression',
  'TSNonNullExpression',
  'TypeCastExpression',
  'ChainExpression',
]);

const REFERENCE_TYPES = new Set([
  'Identifier',
  'MemberExpression',
  'TSAsExpression',
  'TSSatisfiesExpression',
  'TSNonNullExpression',
  'ChainExpression',
]);

const hasWords = (value) => /\p{L}{2}/u.test(value);

function mutatedTarget(reference) {
  let node = reference.identifier;
  while (node.parent?.type === 'MemberExpression' && node.parent.object === node) {
    node = node.parent;
  }
  return node;
}

function mutates(node) {
  const { parent } = node;
  return (
    (parent?.type === 'AssignmentExpression' && parent.left === node) ||
    parent?.type === 'UpdateExpression' ||
    (parent?.type === 'UnaryExpression' && parent.operator === 'delete')
  );
}

function aliasModified(node, sourceCode, seen) {
  const { parent } = node;
  if (
    parent?.type !== 'VariableDeclarator' ||
    parent.init !== node ||
    parent.id.type !== 'Identifier'
  ) {
    return false;
  }
  const alias = findVariable(sourceCode, parent.id);
  return alias ? isModified(alias, sourceCode, seen) : false;
}

function isModified(variable, sourceCode, seen = new Set()) {
  if (seen.has(variable)) return false;
  seen.add(variable);
  return variable.references.some((reference) => {
    if (reference.isWrite() && !reference.init) return true;
    const node = mutatedTarget(reference);
    return mutates(node) || aliasModified(node, sourceCode, seen);
  });
}

function constDefinition(node, sourceCode) {
  const variable = findVariable(sourceCode, node);
  const definition = variable?.defs[0];
  if (
    variable?.defs.length !== 1 ||
    definition?.type !== 'Variable' ||
    definition.parent.kind !== 'const' ||
    isModified(variable, sourceCode)
  ) {
    return undefined;
  }
  return definition;
}

function isObjectFreeze(node, sourceCode) {
  return (
    node.type === 'CallExpression' &&
    node.callee.type === 'MemberExpression' &&
    node.callee.object.name === 'Object' &&
    node.callee.property.name === 'freeze' &&
    !findVariable(sourceCode, node.callee.object)?.defs.length
  );
}

function propertyKey(node, sourceCode, seen) {
  const key = node.type === 'MemberExpression' ? node.property : node.key;
  if (!node.computed && key.type === 'Identifier') return key.name;
  const value = resolve(key, sourceCode, seen);
  return value?.type === 'Literal' &&
    (typeof value.value === 'string' || typeof value.value === 'number')
    ? String(value.value)
    : undefined;
}

function arrayElement(object, key, sourceCode, seen) {
  const index = Number(key);
  if (
    !Number.isInteger(index) ||
    index < 0 ||
    String(index) !== key ||
    object.elements.slice(0, index + 1).some((element) => element?.type === 'SpreadElement')
  ) {
    return undefined;
  }
  return resolve(object.elements[index], sourceCode, seen);
}

function propertyValue(object, key, sourceCode, seen) {
  if (key === undefined) return undefined;
  if (object?.type === 'ArrayExpression') return arrayElement(object, key, sourceCode, seen);
  if (object?.type !== 'ObjectExpression') return undefined;
  for (const property of object.properties.toReversed()) {
    if (property.type !== 'Property') return undefined;
    const name = propertyKey(property, sourceCode, seen);
    if (name === undefined) return undefined;
    if (name === key) {
      return property.kind === 'init' ? resolve(property.value, sourceCode, seen) : undefined;
    }
  }
  return undefined;
}

function resolveIdentifier(node, sourceCode, path) {
  const definition = constDefinition(node, sourceCode);
  if (!definition) return undefined;
  const initial = resolve(definition.node.init, sourceCode, path);
  if (definition.node.id.type === 'Identifier') return initial;
  if (definition.node.id.type !== 'ObjectPattern') return undefined;
  const binding = definition.node.id.properties.find(
    (property) => property.type === 'Property' && property.value === definition.name,
  );
  return propertyValue(
    initial,
    binding && propertyKey(binding, sourceCode, path),
    sourceCode,
    path,
  );
}

function resolve(node, sourceCode, seen = new Set()) {
  if (!node || seen.has(node)) return undefined;
  const path = new Set(seen).add(node);
  if (TRANSPARENT_TYPES.has(node.type)) return resolve(node.expression, sourceCode, path);
  if (node.type === 'Identifier') return resolveIdentifier(node, sourceCode, path);
  if (node.type === 'MemberExpression') {
    const object = resolve(node.object, sourceCode, path);
    const key = propertyKey(node, sourceCode, path);
    return propertyValue(object, key, sourceCode, path);
  }
  if (isObjectFreeze(node, sourceCode)) return resolve(node.arguments[0], sourceCode, path);
  return node;
}

function isArrayJoin(node) {
  return (
    node.type === 'CallExpression' &&
    node.callee.type === 'MemberExpression' &&
    !node.callee.computed &&
    node.callee.property.name === 'join' &&
    node.callee.object.type === 'ArrayExpression'
  );
}

function isConcatenation(node) {
  return (
    node.type === 'LogicalExpression' || (node.type === 'BinaryExpression' && node.operator === '+')
  );
}

function isUnlocalizedText(value, allowedText) {
  const trimmed = value.trim();
  return hasWords(trimmed) && !allowedText.has(trimmed);
}

function textCopy(node, allowedText) {
  if (node.type === 'Literal') {
    return typeof node.value === 'string' && isUnlocalizedText(node.value, allowedText);
  }
  if (node.type === 'TemplateLiteral') {
    return node.quasis.some((part) => isUnlocalizedText(part.value.cooked ?? '', allowedText));
  }
  return undefined;
}

function hasLiteralCopy(node, { sourceCode, allowedText }, seen = new Set()) {
  if (!node || seen.has(node)) return false;
  seen.add(node);
  const check = (child) => hasLiteralCopy(child, { sourceCode, allowedText }, seen);
  const text = textCopy(node, allowedText);
  if (text !== undefined) return text;
  if (node.type === 'ConditionalExpression') return check(node.consequent) || check(node.alternate);
  if (isConcatenation(node)) return check(node.left) || check(node.right);
  if (isArrayJoin(node)) return node.callee.object.elements.some(check);
  if (REFERENCE_TYPES.has(node.type)) return check(resolve(node, sourceCode));
  return false;
}

function jsxElementName(nameNode) {
  if (nameNode?.type === 'JSXIdentifier') return nameNode.name;
  if (nameNode?.type === 'JSXMemberExpression') {
    return `${jsxElementName(nameNode.object)}.${nameNode.property.name}`;
  }
  return undefined;
}

function enclosingComponentName(node) {
  if (node.parent?.type === 'JSXElement') {
    return jsxElementName(node.parent.openingElement.name);
  }
  if (node.parent?.type === 'JSXOpeningElement') {
    return jsxElementName(node.parent.name);
  }
  if (node.parent?.type === 'JSXAttribute' && node.parent.parent?.type === 'JSXOpeningElement') {
    return jsxElementName(node.parent.parent.name);
  }
  return undefined;
}

function accessibilityValueText(expression) {
  if (expression.type !== 'ObjectExpression') return undefined;
  const prop = expression.properties.find(
    (property) =>
      property.type === 'Property' && (property.key.name ?? property.key.value) === 'text',
  );
  return prop?.value;
}

export default {
  meta: {
    type: 'problem',
    docs: { description: 'Disallow hardcoded user-visible copy in JSX' },
    messages: {
      copy: 'Translate user-visible copy, including accessible labels and hints.',
    },
    schema: [
      {
        type: 'object',
        properties: {
          allowedText: {
            type: 'array',
            items: { type: 'string' },
            description: 'Exact trimmed strings allowed without translation, such as brand names.',
          },
          copyProps: {
            type: 'array',
            items: { type: 'string' },
            description: 'Additional JSX prop names that hold user-visible copy.',
          },
          ignoredComponents: {
            type: 'array',
            items: { type: 'string' },
            description: 'JSX component names whose children and props are skipped.',
          },
        },
        additionalProperties: false,
      },
    ],
  },
  create(context) {
    const options = context.options[0] ?? {};
    const allowedText = new Set((options.allowedText ?? []).map((text) => text.trim()));
    const copyProps = new Set([...DEFAULT_COPY_PROPS, ...(options.copyProps ?? [])]);
    const ignoredComponents = new Set(options.ignoredComponents ?? []);
    const state = { sourceCode: context.sourceCode, allowedText };
    const isIgnored = (node) => ignoredComponents.has(enclosingComponentName(node));

    return {
      JSXText(node) {
        if (!isIgnored(node) && isUnlocalizedText(node.value, allowedText)) {
          context.report({ node, messageId: 'copy' });
        }
      },
      JSXExpressionContainer(node) {
        if (isIgnored(node)) return;
        if (node.parent.type === 'JSXAttribute') {
          if (node.parent.name.name === 'accessibilityValue') {
            const text = accessibilityValueText(node.expression);
            if (hasLiteralCopy(text, state)) context.report({ node, messageId: 'copy' });
            return;
          }
          if (!copyProps.has(node.parent.name.name)) return;
        }
        if (hasLiteralCopy(node.expression, state)) context.report({ node, messageId: 'copy' });
      },
      JSXAttribute(node) {
        if (
          !isIgnored(node) &&
          copyProps.has(node.name.name) &&
          node.value?.type === 'Literal' &&
          hasLiteralCopy(node.value, state)
        ) {
          context.report({ node, messageId: 'copy' });
        }
      },
    };
  },
};
