import ts from 'typescript';
import { findVariable, unwrap } from './ast.js';

/** A path or a query on the app's own origin. `//host` is another origin, `#id` stays on the page. */
const INTERNAL = /^(\/(?!\/)|\?)/;
/** Files and API downloads, which the browser has to request. */
const SERVED_BY_HOST = /^\/api\/|^[^?#]*\.[a-z0-9]+(?=$|[?#])/i;

const attributeOf = (element, name) =>
  element.attributes.find(
    (attribute) => attribute.type === 'JSXAttribute' && attribute.name.name === name,
  );

const isSpread = (attribute) => attribute.type === 'JSXSpreadAttribute';

/** Whether the click already does something other than load the address in this tab. */
function isHandled(element) {
  const target = attributeOf(element, 'target');
  return (
    element.attributes.some(isSpread) ||
    attributeOf(element, 'onClick') !== undefined ||
    attributeOf(element, 'download') !== undefined ||
    (target !== undefined && target.value?.value !== '_self')
  );
}

/** The known start of each string the type allows. */
function typeTexts(type) {
  if (type.isUnion()) return type.types.flatMap(typeTexts);
  if (type.isStringLiteral()) return [type.value];
  return (type.flags & ts.TypeFlags.TemplateLiteral) === 0 ? [] : [type.texts[0]];
}

/** The known start of each value the expression can have. A hole in a template ends the text. */
function textsOf(node, context) {
  const value = unwrap(node);
  switch (value?.type) {
    case 'JSXExpressionContainer':
      return textsOf(value.expression, context);
    case 'Literal':
      return typeof value.value === 'string' ? [value.value] : [];
    case 'TemplateLiteral': {
      const [start] = value.quasis;
      return start.value.cooked === '' && value.expressions.length > 0
        ? textsOf(value.expressions[0], context)
        : [value.quasis.map((quasi) => quasi.value.cooked).join('x')];
    }
    case 'BinaryExpression':
      return value.operator === '+' ? textsOf(value.left, context) : [];
    case 'ConditionalExpression':
      return [value.consequent, value.alternate].flatMap((branch) => textsOf(branch, context));
    case 'LogicalExpression':
      return [value.left, value.right].flatMap((branch) => textsOf(branch, context));
    case 'Identifier':
    case 'MemberExpression':
      return referencedTexts(value, context);
    default:
      return [];
  }
}

/** A `const` in the same file can be a template, whose type is only `string`. */
function referencedTexts(node, context) {
  const { services, sourceCode } = context;
  const type = services.program
    .getTypeChecker()
    .getTypeAtLocation(services.esTreeNodeToTSNodeMap.get(node));
  const texts = typeTexts(type);
  if (texts.length > 0 || node.type !== 'Identifier') return texts;
  const [definition] = findVariable(sourceCode, node)?.defs ?? [];
  const isConstant = definition?.type === 'Variable' && definition.parent.kind === 'const';
  return isConstant && definition.node.id.type === 'Identifier'
    ? textsOf(definition.node.init, context)
    : [];
}

export default {
  meta: {
    type: 'problem',
    docs: {
      description: 'Disallow links to a page of the app that load the whole document again',
      requiresTypeChecking: true,
    },
    messages: {
      reload:
        'This link loads the whole app again and drops its state. Use the link component of the router, or say after `--` in a disable comment why the page has to reload.',
    },
    schema: [],
  },
  create(context) {
    const { sourceCode } = context;
    const services = sourceCode.parserServices;
    if (services?.program == null) {
      throw new Error(
        'baukit/no-reloading-link needs type information (parserOptions.projectService).',
      );
    }
    return {
      'JSXOpeningElement[name.name="a"]'(node) {
        const href = attributeOf(node, 'href');
        if (href === undefined || isHandled(node)) return;
        const texts = textsOf(href.value, { services, sourceCode });
        if (texts.some((text) => INTERNAL.test(text) && !SERVED_BY_HOST.test(text))) {
          context.report({ node: href, messageId: 'reload' });
        }
      },
    };
  },
};
