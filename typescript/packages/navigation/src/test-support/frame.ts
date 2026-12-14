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

export function openFrame(url: string): AppFrame {
  const element = document.createElement('iframe');
  element.src = url;
  document.body.append(element);
  if (element.contentWindow === null) throw new Error('The frame has no window.');
  return { element, window: element.contentWindow };
}

/** Loads a document of another site in the frame. A `data:` address has an origin of its own. */
export async function loadOtherSite(frame: AppFrame): Promise<void> {
  const loaded = new Promise((resolve) => {
    frame.element.addEventListener('load', resolve, { once: true });
  });
  frame.element.src = 'data:text/html,<h1>Other site</h1>';
  await loaded;
}

export const heading = (frame: AppFrame): string | null | undefined =>
  visible(frame, 'h1, [role="heading"]').at(-1)?.textContent;

export async function expectScreen(frame: AppFrame, name: string, path: string): Promise<void> {
  await expect
    .poll(() => [heading(frame), frame.window.location.pathname], { timeout: 5000 })
    .toEqual([name, path]);
}

/**
 * Waits for the first screen and for the router to write its state to the entry. A press before that
 * reaches the router before its effects ran, and it then replaces the entry instead of adding one.
 */
export async function expectStarted(frame: AppFrame, name: string, path: string): Promise<void> {
  await expectScreen(frame, name, path);
  await expect
    .poll(() => [frame.window.document.readyState, frame.window.history.state !== null])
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
