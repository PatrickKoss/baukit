import path from 'node:path';
import { isolateVariantEnvironment, variantCacheVersion } from '@baukit/api-runtime/build-variant';
import { getConfig } from 'expo/config/index.js';
import metroConfig from 'expo/metro-config.js';

import { assertQaBuildFlagFromShell } from './scripts/qa-build-flag.mjs';
import { VARIANT_PUBLIC_INPUTS } from './src/product.ts';

const { getDefaultConfig } = metroConfig;

assertQaBuildFlagFromShell(import.meta.dirname);
isolateVariantEnvironment(process.env, { publicInputs: VARIANT_PUBLIC_INPUTS });
const repositoryRoot = path.resolve(import.meta.dirname, '..');
const config = getDefaultConfig(import.meta.dirname);
const { exp: appConfig } = getConfig(import.meta.dirname, {
  isPublicConfig: true,
  skipPlugins: true,
});
config.cacheVersion = variantCacheVersion(process.env, appConfig);
const existingBlockList = config.resolver.blockList;
const ignoredSiblings = new RegExp(
  `^${repositoryRoot.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')}/(?!mobile/)[^/]+/`,
);

config.watchFolders.push(repositoryRoot);
config.resolver.blockList = [
  ...(Array.isArray(existingBlockList) ? existingBlockList : [existingBlockList]),
  ignoredSiblings,
].filter(Boolean);
{% if context.auth_enabled %}
// QA builds swap the fail-closed sign-in client hook for the QA session bootstrap module;
// production, development, and APP_VARIANT builds never bundle QA bootstrap code.
const qaSessionBootstrap =
  process.env.BAUKIT_QA_BUILD === '1' && (process.env.APP_VARIANT ?? '') === '';
const signInClientHook = path.join(import.meta.dirname, 'src', 'sign-in', 'client-hook.ts');
const qaSessionBootstrapHook = path.join(import.meta.dirname, 'src', 'sign-in', 'qa-bootstrap.ts');
{% if not context.auth_oidc %}// Production builds swap the local Keycloak adapter for the provider SDK, so
// the bundle carries neither. QA builds keep signing in against the local realm.
// APP_VARIANT builds sign in against the lab realm in every mode.
const labSignIn = (process.env.APP_VARIANT ?? '') !== '';
const productionSignIn =
  process.env.NODE_ENV === 'production' && process.env.BAUKIT_QA_BUILD !== '1';
const localSignInAdapter = path.join(import.meta.dirname, 'src', 'sign-in', 'local.ts');
const productionSignInAdapter = path.join(import.meta.dirname, 'src', 'sign-in', 'production.ts');
const labSignInAdapter = path.join(import.meta.dirname, 'src', 'sign-in', 'lab.ts');
const replacementSignInAdapter = labSignIn
  ? labSignInAdapter
  : productionSignIn
    ? productionSignInAdapter
    : undefined;
{% endif %}const upstreamResolveRequest = config.resolver.resolveRequest;
config.resolver.resolveRequest = (context, moduleName, platform) => {
  const resolved = (upstreamResolveRequest ?? context.resolveRequest)(
    context,
    moduleName,
    platform,
  );
  if (resolved.type === 'sourceFile') {
    if (qaSessionBootstrap && resolved.filePath === signInClientHook) {
      return { type: 'sourceFile', filePath: qaSessionBootstrapHook };
    }
{% if not context.auth_oidc %}    if (replacementSignInAdapter !== undefined && resolved.filePath === localSignInAdapter) {
      return { type: 'sourceFile', filePath: replacementSignInAdapter };
    }
{% endif %}  }
  return resolved;
};
{% endif %}
export default config;
