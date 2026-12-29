import {
  ActionGenerator,
  actions,
  always,
  eventually,
  next,
  now,
  weighted,
} from '@antithesishq/bombadil';
import {
  extract,
  getFingerprint,
  registerCustomAction,
  type ActionTemplate,
} from '@antithesishq/bombadil/browser';
import { defaultActions } from '@antithesishq/bombadil/browser/defaults';

import { qaConfig } from '../qa.config.ts';
import {
  dialogsWithoutAnswer,
  escapeIsExcused,
  hasOpenList,
  hasUsableButton,
  strictDialogs,
} from './dialogs.ts';
import { MISSING_STUB_STATUS } from './stubs.ts';
import { visibleTexts } from './texts.ts';

export {
  noConsoleErrors,
  noHttpErrorCodes,
  noUncaughtExceptions,
  noUnhandledPromiseRejections,
} from '@antithesishq/bombadil/browser/defaults';

const SETTLE_SECONDS = 10;
const CLOSE_SECONDS = 5;
const ESCAPE = 27;
const RAW_VALUE = /\b(?:undefined|NaN)\b|\[object \w+\]/;
const MAX_RESOURCE_TIMINGS = 100_000;

const blank = extract((state) => visibleTexts(state).length === 0);
export const pageIsNotBlank = always(
  now(() => blank.current).implies(
    eventually(() => !blank.current).within(SETTLE_SECONDS, 'seconds'),
  ),
);

const LOADING_TEXT = qaConfig.loadingText ?? 'Loading';

function matchesLoadingText(text: string): boolean {
  return typeof LOADING_TEXT === 'string'
    ? text.includes(LOADING_TEXT)
    : text.search(LOADING_TEXT) >= 0;
}

const loadingTexts = extract((state) => visibleTexts(state).filter(matchesLoadingText));
export const loadingEnds = always(
  now(() => loadingTexts.current.length > 0).implies(
    eventually(() => loadingTexts.current.length === 0).within(SETTLE_SECONDS, 'seconds'),
  ),
);

const rawValues = extract((state) => visibleTexts(state).filter((text) => RAW_VALUE.test(text)));
export const noRawValues = always(() => rawValues.current.length === 0);

const overflowPixels = extract(
  ({ document: { documentElement } }) => documentElement.scrollWidth - documentElement.clientWidth,
);
export const noHorizontalOverflow = always(() => overflowPixels.current <= 0);

const pathsWithoutStub = extract(({ window: { performance } }) => {
  performance.setResourceTimingBufferSize(MAX_RESOURCE_TIMINGS);
  return performance
    .getEntriesByType('resource')
    .filter((entry) => (entry as PerformanceResourceTiming).responseStatus === MISSING_STUB_STATUS)
    .map((entry) => new URL(entry.name).pathname);
});
export const everyApiCallHasAStub = always(() => pathsWithoutStub.current.length === 0);

const openDialogs = extract(({ document }) =>
  [...document.querySelectorAll('[role="dialog"], [role="alertdialog"], dialog[open]')]
    .filter((dialog) => dialog.checkVisibility())
    .map((dialog) => {
      const { testId, accessibleName: name } = getFingerprint(dialog);
      const hasFocus = dialog.contains(document.activeElement);
      return { testId, name, hasFocus, hasUsableButton: hasUsableButton(dialog) };
    }),
);
const listIsOpen = extract(({ document }) => hasOpenList(document));
const dialogsThatStayOpen = qaConfig.dialogsThatStayOpen ?? [];
const strictCount = () => strictDialogs(openDialogs.current, dialogsThatStayOpen).length;
/** How many dialogs the next Escape could close if every one of them follows the rule. */
const closableCount = () =>
  listIsOpen.current || escapeIsExcused(openDialogs.current, dialogsThatStayOpen)
    ? 0
    : strictCount();
const hasDialogWithoutAnswer = () =>
  dialogsWithoutAnswer(openDialogs.current, dialogsThatStayOpen).length > 0;
const lastAction = extract(({ lastAction: action }) => {
  const isKey = typeof action === 'object' && action !== null && 'PressKey' in action;
  if (isKey && action.PressKey.code === ESCAPE) return 'escape';
  return action === 'Wait' ? 'wait' : 'other';
});
export const escapeClosesTheDialog = always(() => {
  const open = closableCount();
  return now(() => open > 0).implies(
    next(() =>
      now(() => lastAction.current === 'escape').implies(
        eventually(() => strictCount() < open).within(CLOSE_SECONDS, 'seconds'),
      ),
    ),
  );
});

export const listedDialogsHaveAButton = always(
  now(hasDialogWithoutAnswer).implies(
    eventually(() => !hasDialogWithoutAnswer()).within(CLOSE_SECONDS, 'seconds'),
  ),
);

const pressEscape = actions(() =>
  openDialogs.current.length > 0 ? [{ PressKey: { code: ESCAPE } }] : [],
);

const openPath = registerCustomAction('openPath', (_document, window, path: string) => {
  window.location.assign(path);
  return Promise.resolve();
});
const openScreen = actions(() =>
  [...qaConfig.routes, ...qaConfig.routeStates].map(({ path }) => openPath(path)),
);

const session = qaConfig.authentication?.localStorage ?? [];
const signedOut = extract(({ window: { localStorage } }) =>
  session.some(({ key }) => localStorage.getItem(key) === null),
);
const installSession = registerCustomAction('installSession', (_document, window) => {
  for (const { key, value } of session) window.localStorage.setItem(key, value);
  window.location.reload();
  return Promise.resolve();
});
const signIn = actions(() => (signedOut.current ? [installSession()] : []));

const everything = weighted([
  [20, defaultActions],
  [2, pressEscape],
  [1, openScreen],
  [1, signIn],
]);
const wait = actions<ActionTemplate>(() => ['Wait']);

let dialogsBefore = 0;
let dialogsAtEscape = Infinity;

/** Leaving the page, or a click on Cancel, would hide that the page itself never recovers. */
function mustWait(): boolean {
  if (lastAction.current === 'escape') dialogsAtEscape = dialogsBefore || Infinity;
  if (lastAction.current === 'other') dialogsAtEscape = Infinity;
  dialogsBefore = closableCount();
  return (
    blank.current ||
    loadingTexts.current.length > 0 ||
    hasDialogWithoutAnswer() ||
    strictCount() >= dialogsAtEscape
  );
}

export const explore = new ActionGenerator(() => (mustWait() ? wait : everything).generate());
