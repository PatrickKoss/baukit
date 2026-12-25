import type { QaDialogException } from '../qa.config.ts';

export interface OpenDialog {
  readonly testId: string | null;
  readonly name: string | null;
  readonly hasFocus: boolean;
  /** A button is visible, enabled and in the tab order. */
  readonly hasUsableButton: boolean;
}

/** An entry without a reason excuses nothing. */
function isExcused(dialog: OpenDialog, exceptions: readonly QaDialogException[]): boolean {
  return exceptions.some(
    (entry) =>
      entry.reason.trim() !== '' &&
      ('testId' in entry ? entry.testId === dialog.testId : entry.name === dialog.name),
  );
}

/** The open dialogs that Escape has to close. */
export function strictDialogs(
  dialogs: readonly OpenDialog[],
  exceptions: readonly QaDialogException[],
): OpenDialog[] {
  return dialogs.filter((dialog) => !isExcused(dialog, exceptions));
}

/** While a listed dialog has the focus, Escape goes to it and not to a dialog below it. */
export function escapeIsExcused(
  dialogs: readonly OpenDialog[],
  exceptions: readonly QaDialogException[],
): boolean {
  return dialogs.some((dialog) => dialog.hasFocus && isExcused(dialog, exceptions));
}

/**
 * Chromium closes the open list of a `select` on Escape without a key event for the page, so that
 * Escape cannot close a dialog. A browser that does not know `:open` reports no open list.
 */
export function hasOpenList(document: Document): boolean {
  return CSS.supports('selector(select:open)') && document.querySelector('select:open') !== null;
}

/** The listed dialogs that leave a keyboard user without a way to answer. */
export function dialogsWithoutAnswer(
  dialogs: readonly OpenDialog[],
  exceptions: readonly QaDialogException[],
): OpenDialog[] {
  return dialogs.filter((dialog) => isExcused(dialog, exceptions) && !dialog.hasUsableButton);
}

const BUTTONS =
  'button, [role="button"], input[type="button"], input[type="submit"], input[type="reset"]';

export function hasUsableButton(dialog: Element): boolean {
  return [...dialog.querySelectorAll<HTMLElement>(BUTTONS)].some(
    (button) =>
      button.checkVisibility({ visibilityProperty: true }) &&
      button.tabIndex >= 0 &&
      !button.matches(':disabled, [aria-disabled="true"]') &&
      button.closest('[inert], [aria-hidden="true"]') === null,
  );
}

const QUOTES = ["'", '"', '`', '/'];

/** What is wrong with the entries, given the source text of the product's tests. */
export function exceptionProblems(
  exceptions: readonly QaDialogException[],
  testSources: readonly string[],
): string[] {
  return exceptions.flatMap((entry) => {
    const label = 'testId' in entry ? entry.testId : entry.name;
    if (label.trim() === '') return ['an entry has an empty testId or name'];
    const isNamed = testSources.some((source) =>
      QUOTES.some((quote) => source.includes(`${quote}${label}${quote}`)),
    );
    return [
      ...(entry.reason.trim() === '' ? [`"${label}" has no reason`] : []),
      ...(isNamed ? [] : [`no test names "${label}"`]),
    ];
  });
}
