import noBareRouterBack from './rules/no-bare-router-back.js';
import noCastEnv from './rules/no-cast-env.js';
import noCatchOnlyExpect from './rules/no-catch-only-expect.js';
import noDeferredSetState from './rules/no-deferred-set-state.js';
import noDiscardedError from './rules/no-discarded-error.js';
import noEmptyExpect from './rules/no-empty-expect.js';
import noErrorMessageText from './rules/no-error-message-text.js';
import noHiddenParameterTab from './rules/no-hidden-parameter-tab.js';
import noHookResultProp from './rules/no-hook-result-prop.js';
import noImplicitLocaleFormat from './rules/no-implicit-locale-format.js';
import noLocalTypeGuard from './rules/no-local-type-guard.js';
import noMissingDeviceCrypto from './rules/no-missing-device-crypto.js';
import noMissingHermesApi from './rules/no-missing-hermes-api.js';
import noNumberFallback from './rules/no-number-fallback.js';
import noPartialFake from './rules/no-partial-fake.js';
import noReactMock from './rules/no-react-mock.js';
import noReloadingLink from './rules/no-reloading-link.js';
import noSetterBag from './rules/no-setter-bag.js';
import noStickyRejection from './rules/no-sticky-rejection.js';
import noTestBranch from './rules/no-test-branch.js';
import noTextInstantOrder from './rules/no-text-instant-order.js';
import noUncheckedFixture from './rules/no-unchecked-fixture.js';
import noUnlocalizedCopy from './rules/no-unlocalized-copy.js';
import noUpdaterSideEffect from './rules/no-updater-side-effect.js';
import noUtcDay from './rules/no-utc-day.js';
import preferAsyncAction from './rules/prefer-async-action.js';
import secureStoreAccessible from './rules/secure-store-accessible.js';
import secureStoreKey from './rules/secure-store-key.js';
import stableAsyncLoad from './rules/stable-async-load.js';
import tabsBackBehavior from './rules/tabs-back-behavior.js';
import typedErrorCode from './rules/typed-error-code.js';

/** The rules that point to the helpers in Baukit's own packages. */
export const baukitPlugin = {
  meta: { name: '@baukit/eslint-config' },
  rules: {
    'no-bare-router-back': noBareRouterBack,
    'no-cast-env': noCastEnv,
    'no-catch-only-expect': noCatchOnlyExpect,
    'no-deferred-set-state': noDeferredSetState,
    'no-discarded-error': noDiscardedError,
    'no-empty-expect': noEmptyExpect,
    'no-error-message-text': noErrorMessageText,
    'no-hidden-parameter-tab': noHiddenParameterTab,
    'no-hook-result-prop': noHookResultProp,
    'no-implicit-locale-format': noImplicitLocaleFormat,
    'no-local-type-guard': noLocalTypeGuard,
    'no-missing-device-crypto': noMissingDeviceCrypto,
    'no-missing-hermes-api': noMissingHermesApi,
    'no-number-fallback': noNumberFallback,
    'no-partial-fake': noPartialFake,
    'no-react-mock': noReactMock,
    'no-reloading-link': noReloadingLink,
    'no-setter-bag': noSetterBag,
    'no-sticky-rejection': noStickyRejection,
    'no-test-branch': noTestBranch,
    'no-text-instant-order': noTextInstantOrder,
    'no-unchecked-fixture': noUncheckedFixture,
    'no-unlocalized-copy': noUnlocalizedCopy,
    'no-updater-side-effect': noUpdaterSideEffect,
    'no-utc-day': noUtcDay,
    'prefer-async-action': preferAsyncAction,
    'secure-store-accessible': secureStoreAccessible,
    'secure-store-key': secureStoreKey,
    'stable-async-load': stableAsyncLoad,
    'tabs-back-behavior': tabsBackBehavior,
    'typed-error-code': typedErrorCode,
  },
};
