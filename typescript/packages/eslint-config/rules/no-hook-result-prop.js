import ts from 'typescript';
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

function hasMethod(checker, type) {
  if (checker.isArrayType(type) || checker.isTupleType(type)) return false;
  return checker
    .getPropertiesOfType(type)
    .some(
      (property) =>
        checker.getNonNullableType(checker.getTypeOfSymbol(property)).getCallSignatures().length >
        0,
    );
}

/** Whether the hook returns state with actions. A value, such as a theme or a style sheet, is a fine prop. */
function isHookState(checker, type) {
  const parts = type.isUnion() ? type.types : [type];
  return parts.some((part) => (part.flags & ts.TypeFlags.Object) !== 0 && hasMethod(checker, part));
}

export default {
  meta: {
    type: 'suggestion',
    docs: {
      description: 'Disallow props typed as the result of a hook',
      requiresTypeChecking: true,
    },
    messages: {
      result:
        'This ties the component to all of `{{hook}}`. Declare the fields the component uses as its props.',
    },
    schema: [],
  },
  create: (context) => {
    const services = context.sourceCode.parserServices;
    if (services?.program == null) {
      throw new Error(
        'baukit/no-hook-result-prop needs type information (parserOptions.projectService).',
      );
    }
    const checker = services.program.getTypeChecker();
    return {
      'TSPropertySignature > TSTypeAnnotation > TSTypeReference'(node) {
        const [query] = node.typeArguments?.params ?? [];
        if (node.typeName.name !== 'ReturnType' || !isHook(query) || !isProps(node)) return;
        const type = checker.getTypeAtLocation(services.esTreeNodeToTSNodeMap.get(node));
        if (!isHookState(checker, type)) return;
        context.report({ node, messageId: 'result', data: { hook: query.exprName.name } });
      },
    };
  },
};
