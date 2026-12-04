import noDiscardedError from './rules/no-discarded-error.js';
import noErrorMessageText from './rules/no-error-message-text.js';
import noStickyRejection from './rules/no-sticky-rejection.js';
import preferAsyncAction from './rules/prefer-async-action.js';
import stableAsyncLoad from './rules/stable-async-load.js';
import typedErrorCode from './rules/typed-error-code.js';

/** The rules that point to the helpers in Baukit's own packages. */
export const baukitPlugin = {
  meta: { name: '@baukit/eslint-config' },
  rules: {
    'no-discarded-error': noDiscardedError,
    'no-error-message-text': noErrorMessageText,
    'no-sticky-rejection': noStickyRejection,
    'prefer-async-action': preferAsyncAction,
    'stable-async-load': stableAsyncLoad,
    'typed-error-code': typedErrorCode,
  },
};
