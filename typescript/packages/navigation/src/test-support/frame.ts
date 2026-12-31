import { expect } from 'vitest';

/** An app in its own frame, with its own history entries. */
export interface AppFrame {
  readonly element: HTMLIFrameElement;
  readonly window: Window;
}

const NAMED = '[role="button"], button';

const isVisible = (element: Element) =>
  element.checkVisibility({ visibilityProperty: true }) &&
  element.closest('[aria-hidden="true"]') === null;

function visible(frame: AppFrame, selector: string): readonly Element[] {
  return [...frame.window.document.querySelectorAll(selector)].filter(isVisible);
}

const nextLoad = (element: HTMLIFrameElement): Promise<unknown> =>
  new Promise((resolve) => {
    element.addEventListener('load', resolve, { once: true });
  });

/**
 * Opens an app in a frame of its own. All frames share the history of the page, and a removed frame can
 * leave entries ahead. WebKit then forgets the `history.state` of the first entry of the next frame, so
 * each frame starts behind an entry of its own.
 *
 * The frame has loaded the scripts of the app when it returns. A cold test server takes seconds to
 * deliver them, and that time belongs to no screen.
 */
export async function openFrame(url: string): Promise<AppFrame> {
  window.history.pushState(null, '');
  const element = document.createElement('iframe');
  const loaded = nextLoad(element);
  element.src = url;
  document.body.append(element);
  await loaded;
  if (element.contentWindow === null) throw new Error('The frame has no window.');
  return { element, window: element.contentWindow };
}

/** Loads a document of another site in the frame. A `data:` address has an origin of its own. */
export async function loadOtherSite(frame: AppFrame): Promise<void> {
  const loaded = nextLoad(frame.element);
  frame.element.src = 'data:text/html,<h1>Other site</h1>';
  await loaded;
}

/** Reloads the page and waits until the frame holds the new document. */
export async function reloadFrame(frame: AppFrame): Promise<void> {
  const before = frame.window.document;
  frame.window.location.reload();
  await expect.poll(() => frame.window.document !== before).toBe(true);
}

export const heading = (frame: AppFrame): string | null | undefined =>
  visible(frame, 'h1, [role="heading"]').at(-1)?.textContent;

// WebKit throws a SecurityError on the 101st history update of a page within 10 seconds, and the
// test files that run one after another share a page:
// https://github.com/WebKit/WebKit/blob/main/Source/WebCore/page/History.cpp
const HISTORY_WINDOW_MS = 10_000;
const HISTORY_BUDGET = 70;

const isTimes = (value: unknown): value is number[] =>
  Array.isArray(value) && value.every((time) => typeof time === 'number');

function historyUpdates(): readonly number[] {
  const ledger: unknown =
    window.top === null ? undefined : Reflect.get(window.top, 'historyUpdates');
  return isTimes(ledger) ? ledger : [];
}

async function keepHistoryBudget(): Promise<void> {
  const recent = historyUpdates().filter((time) => Date.now() - time < HISTORY_WINDOW_MS);
  const excess = recent.length - HISTORY_BUDGET;
  const freedAt = recent[excess - 1];
  if (excess <= 0 || freedAt === undefined) return;
  await new Promise((resolve) => setTimeout(resolve, freedAt + HISTORY_WINDOW_MS - Date.now()));
}

export async function expectScreen(frame: AppFrame, name: string, path: string): Promise<void> {
  await expect
    .poll(() => [heading(frame), frame.window.location.pathname], { timeout: 5000 })
    .toEqual([name, path]);
  await keepHistoryBudget();
}

/**
 * Waits for the first screen and for the router to write its state to the entry. A press before that
 * reaches the router before its effects ran, and it then replaces the entry instead of adding one. The
 * router misses a browser Back that early. An entry the user returns to has a state from before, so
 * only a write of this page load counts.
 */
export async function expectStarted(frame: AppFrame, name: string, path: string): Promise<void> {
  await expectScreen(frame, name, path);
  await expect
    .poll(() => [
      frame.window.document.readyState,
      Reflect.get(frame.window, 'hasWrittenHistory') === true,
    ])
    .toEqual(['complete', true]);
  await new Promise((resolve) => frame.window.requestAnimationFrame(resolve));
}

export function press(frame: AppFrame, name: string): void {
  const control = visible(frame, NAMED).find((element) => element.textContent === name);
  if (control === undefined) throw new Error(`No visible control named ${name}.`);
  control.dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true }));
}

function noteField(frame: AppFrame): HTMLInputElement {
  const [field] = visible(frame, '[aria-label="Note"]');
  if (field === undefined) throw new Error('No visible note field.');
  return field as HTMLInputElement;
}

export const note = (frame: AppFrame): string => noteField(frame).value;

/** The field is uncontrolled, so its text lives exactly as long as its screen. */
export function writeNote(frame: AppFrame, text: string): void {
  noteField(frame).value = text;
}
