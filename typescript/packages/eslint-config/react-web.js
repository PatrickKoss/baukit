import jsxA11y from 'eslint-plugin-jsx-a11y';
import { react, sourceFiles } from './presets.js';

/** Label text may sit in `label > span > strong`, one level deeper than the jsx-a11y default. */
const LABEL_TEXT_DEPTH = 3;

/** A named `region` may take `tabIndex={0}` so the keyboard can scroll it (axe `scrollable-region-focusable`). */
const TABINDEX_ROLES = ['tabpanel', 'region'];

/** The jsx-a11y recommended rules for DOM JSX in `files`. */
export const domAccessibility = (files) => ({
  ...jsxA11y.flatConfigs.recommended,
  files,
  rules: {
    ...jsxA11y.flatConfigs.recommended.rules,
    'jsx-a11y/label-has-associated-control': ['error', { depth: LABEL_TEXT_DEPTH }],
    'jsx-a11y/no-noninteractive-tabindex': [
      'error',
      { tags: [], roles: TABINDEX_ROLES, allowExpressionValues: true },
    ],
  },
});

/** `react` plus the jsx-a11y recommended rules for DOM JSX in `domFiles`. */
export function reactWeb({ files = sourceFiles, domFiles = ['**/*.tsx'] } = {}) {
  return [...react({ files }), domAccessibility(domFiles)];
}
