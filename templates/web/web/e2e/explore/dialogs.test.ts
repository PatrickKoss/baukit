// @vitest-environment jsdom

import { globSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { qaConfig, type QaDialogException } from '../qa.config.ts';
import {
  dialogsWithoutAnswer,
  escapeIsExcused,
  exceptionProblems,
  hasOpenList,
  hasUsableButton,
  strictDialogs,
  type OpenDialog,
} from './dialogs.ts';

const WEB = join(import.meta.dirname, '../..');
const REASON = 'The game needs an answer.';

const question: OpenDialog = {
  testId: 'question',
  name: 'Which one is it?',
  hasFocus: true,
  hasUsableButton: true,
};
const settings: OpenDialog = { ...question, testId: null, name: 'Settings', hasFocus: false };
const listed: QaDialogException[] = [{ testId: 'question', reason: REASON }];

describe('strictDialogs', () => {
  it.each<[string, QaDialogException[], OpenDialog[]]>([
    ['an empty list', [], [question, settings]],
    ['a data-testid', listed, [settings]],
    ['an accessible name', [{ name: 'Which one is it?', reason: REASON }], [settings]],
    ['a part of the name', [{ name: 'Which one', reason: REASON }], [question, settings]],
    ['a blank reason', [{ testId: 'question', reason: ' ' }], [question, settings]],
  ])('keeps the right dialogs for %s', (_case, exceptions, strict) => {
    expect(strictDialogs([question, settings], exceptions)).toEqual(strict);
  });
});

describe('escapeIsExcused', () => {
  it('holds only while a listed dialog has the focus', () => {
    expect(escapeIsExcused([settings, question], listed)).toBe(true);
    expect(escapeIsExcused([{ ...settings, hasFocus: true }], listed)).toBe(false);
    expect(
      escapeIsExcused(
        [
          { ...question, hasFocus: false },
          { ...settings, hasFocus: true },
        ],
        listed,
      ),
    ).toBe(false);
  });
});

describe('hasOpenList', () => {
  afterEach(() => {
    vi.unstubAllGlobals();
    vi.restoreAllMocks();
  });

  it.each([
    ['an open list', document.createElement('select'), true],
    ['no open list', null, false],
  ])('sees %s', (_case, match, expected) => {
    vi.stubGlobal('CSS', { supports: () => true });
    vi.spyOn(document, 'querySelector').mockReturnValue(match);

    expect(hasOpenList(document)).toBe(expected);
  });

  it('reports no open list in a browser that does not know the selector', () => {
    vi.stubGlobal('CSS', { supports: () => false });
    vi.spyOn(document, 'querySelector').mockImplementation(() => {
      throw new SyntaxError('unknown pseudo-class');
    });

    expect(hasOpenList(document)).toBe(false);
  });
});

describe('dialogsWithoutAnswer', () => {
  it('names a listed dialog without a usable button and no other dialog', () => {
    const stuck = { ...question, hasUsableButton: false };

    expect(dialogsWithoutAnswer([stuck], listed)).toEqual([stuck]);
    expect(dialogsWithoutAnswer([question], listed)).toEqual([]);
    expect(dialogsWithoutAnswer([{ ...settings, hasUsableButton: false }], listed)).toEqual([]);
  });
});

describe('hasUsableButton', () => {
  beforeEach(() => {
    Element.prototype.checkVisibility = function checkVisibility(this: Element) {
      return this.closest('[hidden]') === null;
    };
  });
  afterEach(() => {
    Reflect.deleteProperty(Element.prototype, 'checkVisibility');
  });

  it.each([
    ['<button>Yes</button>', true],
    ['<input type="submit" value="Yes">', true],
    ['<div role="button" tabindex="0">Yes</div>', true],
    ['<button disabled>Yes</button><button>No</button>', true],
    ['<p>Wait</p>', false],
    ['<a href="/">Home</a>', false],
    ['<button disabled>Yes</button>', false],
    ['<fieldset disabled><button>Yes</button></fieldset>', false],
    ['<button aria-disabled="true">Yes</button>', false],
    ['<button tabindex="-1">Yes</button>', false],
    ['<div role="button">Yes</div>', false],
    ['<button hidden>Yes</button>', false],
    ['<div inert><button>Yes</button></div>', false],
    ['<div aria-hidden="true"><button>Yes</button></div>', false],
  ])('says for %s: %s', (html, expected) => {
    const dialog = document.createElement('div');
    dialog.innerHTML = html;

    expect(hasUsableButton(dialog)).toBe(expected);
  });
});

describe('exceptionProblems', () => {
  const named = "page.getByTestId('question')";

  it.each<[string, QaDialogException, string, string[]]>([
    ['a test names it', { testId: 'question', reason: REASON }, named, []],
    ['a pattern names it', { name: 'Quit now', reason: REASON }, '{ name: /Quit now/ }', []],
    [
      'the reason is blank',
      { testId: 'question', reason: ' ' },
      named,
      ['"question" has no reason'],
    ],
    [
      'only a longer text contains it',
      { testId: 'quest', reason: REASON },
      named,
      ['no test names "quest"'],
    ],
    [
      'the name is blank',
      { name: '', reason: REASON },
      "''",
      ['an entry has an empty testId or name'],
    ],
  ])('reports what is wrong when %s', (_case, entry, source, problems) => {
    expect(exceptionProblems([entry], [source])).toEqual(problems);
  });
});

describe('dialogsThatStayOpen in qa.config.ts', () => {
  it('gives a reason for each dialog, and a test of the app names it', () => {
    const tests = globSync('{src,e2e}/**/*.{test,spec}.{ts,tsx}', { cwd: WEB })
      .filter((path) => !path.startsWith(join('e2e', 'explore')))
      .map((path) => readFileSync(join(WEB, path), 'utf8'));

    expect(exceptionProblems(qaConfig.dialogsThatStayOpen ?? [], tests)).toEqual([]);
  });
});
