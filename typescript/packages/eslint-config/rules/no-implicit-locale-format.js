import { propertyName } from './ast.js';

const LOCALE_METHODS = new Set(['toLocaleDateString', 'toLocaleTimeString', 'toLocaleString']);
const INTL_FORMATTERS = new Set(['DateTimeFormat', 'NumberFormat', 'RelativeTimeFormat']);
const DEFAULT_DISALLOWED_LOCALES = new Set(['en-us', 'en-gb']);

function isUndefinedExpr(node) {
  if (!node) return true;
  if (node.type === 'Identifier' && node.name === 'undefined') return true;
  return node.type === 'UnaryExpression' && node.operator === 'void';
}

function isIntlFormatter(callee) {
  return (
    callee.type === 'MemberExpression' &&
    !callee.computed &&
    callee.object.type === 'Identifier' &&
    callee.object.name === 'Intl' &&
    INTL_FORMATTERS.has(propertyName(callee))
  );
}

function hardcodedLocale(node, allowedLocales) {
  if (!node || node.type !== 'Literal' || typeof node.value !== 'string') return undefined;
  const normalized = node.value.toLowerCase();
  if (allowedLocales.has(normalized)) return undefined;
  return DEFAULT_DISALLOWED_LOCALES.has(normalized) ? node.value : undefined;
}

export default {
  meta: {
    type: 'problem',
    docs: {
      description: 'Disallow implicit runtime locale or hardcoded English locale in formatters',
    },
    messages: {
      implicitLocale:
        'Pass an explicit locale to `{{method}}` instead of relying on the runtime default locale.',
      hardcodedLocale:
        'Do not hardcode locale `{{locale}}` in `Intl.{{formatter}}`; pass the active user locale.',
    },
    schema: [
      {
        type: 'object',
        properties: {
          allowedLocales: {
            type: 'array',
            items: { type: 'string' },
            description: 'Hardcoded locale strings explicitly allowed in Intl formatters.',
          },
        },
        additionalProperties: false,
      },
    ],
  },
  create(context) {
    const options = context.options[0] ?? {};
    const allowedLocales = new Set(
      (options.allowedLocales ?? []).map((locale) => locale.toLowerCase()),
    );

    function checkIntl(node) {
      if (!isIntlFormatter(node.callee)) return;
      const locale = hardcodedLocale(node.arguments[0], allowedLocales);
      if (locale === undefined) return;
      context.report({
        node,
        messageId: 'hardcodedLocale',
        data: { locale, formatter: propertyName(node.callee) },
      });
    }

    return {
      CallExpression(node) {
        const method = propertyName(node.callee);
        if (LOCALE_METHODS.has(method) && isUndefinedExpr(node.arguments[0])) {
          context.report({ node, messageId: 'implicitLocale', data: { method } });
          return;
        }
        checkIntl(node);
      },
      NewExpression: checkIntl,
    };
  },
};
