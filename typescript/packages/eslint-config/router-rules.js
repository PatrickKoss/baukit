import { isDeepStrictEqual } from 'node:util';
import reactRefresh from 'eslint-plugin-react-refresh';

const REFRESH_RULE = 'react-refresh/only-export-components';
const THROW_RULE = '@typescript-eslint/only-throw-error';
const [, refreshOptions] = reactRefresh.configs.vite.rules[REFRESH_RULE];

/**
 * A TanStack Router file route exports `Route` next to its component, and its loader throws
 * `redirect()` or `notFound()`. The audit accepts exactly these options and nothing looser.
 */
const tanstackRouteRules = {
  [REFRESH_RULE]: ['error', { ...refreshOptions, allowExportNames: ['Route'] }],
  [THROW_RULE]: [
    'error',
    {
      allow: [
        { from: 'package', package: '@tanstack/router-core', name: ['NotFoundError', 'Redirect'] },
      ],
    },
  ],
};

/** The route rules for the TanStack Router file routes in `files`. */
export function tanstackRoutes(files) {
  return files === undefined ? [] : [{ files, rules: tanstackRouteRules }];
}

/** Whether a file's effective rules carry the route options `tanstackRoutes` sets. */
export function hasTanstackRouteRules(rules) {
  return Object.entries(tanstackRouteRules).every(([rule, [, options]]) =>
    isDeepStrictEqual(rules[rule]?.slice(1), [options]),
  );
}

/** The rules that keep Back working in an Expo Router app. */
export const expoRouterRules = {
  'baukit/no-bare-router-back': 'error',
  'baukit/no-hidden-parameter-tab': 'error',
  'baukit/tabs-back-behavior': 'error',
};
