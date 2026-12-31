/** WCAG 2.2 level A and AA, as in the browser tests of the generated web app. */
export const WCAG_AA_TAGS = ['wcag2a', 'wcag2aa', 'wcag21a', 'wcag21aa', 'wcag22aa'];

const CONTRAST_RULE = 'color-contrast';

/**
 * One line for each element that breaks a rule, whatever impact axe gives it, and for each text whose contrast axe
 * cannot measure.
 */
export function axeProblems({ violations, incomplete }) {
  const unmeasured = incomplete.filter(({ id }) => id === CONTRAST_RULE);
  return [...violations, ...unmeasured].flatMap(({ id, help, nodes }) =>
    nodes.map(({ target, failureSummary, any }) => {
      const reason = failureSummary ?? any.map(({ message }) => message).join(' ');
      return `${id} at ${target.flat().join(' ')}: ${help}. ${reason.replace(/\s+/gu, ' ')}`;
    }),
  );
}
