import { ancestor, isFunction } from './ast.js';

const isHook = (node) => node?.type === 'TSTypeQuery' && /^use[A-Z]/.test(node.exprName.name);

const TYPE_DECLARATIONS = new Set(['TSInterfaceDeclaration', 'TSTypeAliasDeclaration']);

/** Whether the type belongs to a component: `XProps`, or the parameter of `function X`. */
function isProps(node) {
  const owner = ancestor(
    node,
    (parent) => isFunction(parent) || TYPE_DECLARATIONS.has(parent.type),
  );
  if (owner === undefined) return false;
  if (TYPE_DECLARATIONS.has(owner.type)) return owner.id.name.endsWith('Props');
  return /^[A-Z]/.test(owner.id?.name ?? owner.parent.id?.name);
}

export default {
  meta: {
    type: 'suggestion',
    docs: { description: 'Disallow props typed as the result of a hook' },
    messages: {
      result:
        'This ties the component to all of `{{hook}}`. Declare the fields the component uses as its props.',
    },
    schema: [],
  },
  create: (context) => ({
    'TSPropertySignature > TSTypeAnnotation > TSTypeReference'(node) {
      const [query] = node.typeArguments?.params ?? [];
      if (node.typeName.name !== 'ReturnType' || !isHook(query) || !isProps(node)) return;
      context.report({ node, messageId: 'result', data: { hook: query.exprName.name } });
    },
  }),
};
