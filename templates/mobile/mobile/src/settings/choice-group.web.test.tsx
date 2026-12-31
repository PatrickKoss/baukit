{% if context.pwa and not context.web %}{% raw %}/** @jest-environment jsdom */
import { act, useState, type ReactElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';

jest.mock('react-native', () => jest.requireActual<object>('react-native-web'));
jest.mock('react-i18next', () => ({
  useTranslation: () => ({ t: (key: string) => `text of ${key}` }),
}));
jest.mock('../theme', () => {
  const { textFaces: font } = jest.requireActual<typeof import('../text-faces')>('../text-faces');
  const theme = { color: {}, font, space: { small: 8, medium: 16 }, radius: { button: 8 } };
  return { useTheme: () => ({ theme }) };
});

import { ChoiceGroup } from './choice-group';

const CHOICES = [
  { value: 'system', label: 'System' },
  { value: 'light', label: 'Light' },
  { value: 'dark', label: 'Dark' },
];

let root: Root;
let save: jest.Mock<Promise<void>, [string]>;

function Colors({ initial }: { readonly initial: string }): ReactElement {
  const [selected, setSelected] = useState(initial);
  return (
    <ChoiceGroup
      choices={CHOICES}
      label="Colors"
      onSelect={async (value) => {
        await save(value);
        setSelected(value);
      }}
      selected={selected}
    />
  );
}

async function show(initial: string): Promise<void> {
  await act(async () => {
    root.render(<Colors initial={initial} />);
    await Promise.resolve();
  });
}

function radio(name: string): HTMLElement {
  const found = [...document.querySelectorAll<HTMLElement>('[role="radio"]')].find(
    (element) => element.textContent === name,
  );
  if (found === undefined) throw new Error(`There is no choice "${name}".`);
  return found;
}

function names(selector: string): (string | null)[] {
  return [...document.querySelectorAll(selector)].map((element) => element.textContent);
}

function focus(name: string): void {
  act(() => {
    radio(name).focus();
  });
}

/** Presses a key where the focus is and says whether the page may still scroll. */
async function press(key: string): Promise<boolean> {
  const event = new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true });
  await act(async () => {
    document.activeElement?.dispatchEvent(event);
    document.activeElement?.dispatchEvent(new KeyboardEvent('keyup', { key, bubbles: true }));
    await Promise.resolve();
  });
  return !event.defaultPrevented;
}

beforeEach(() => {
  Reflect.set(globalThis, 'IS_REACT_ACT_ENVIRONMENT', true);
  save = jest.fn<Promise<void>, [string]>(() => Promise.resolve());
  const page = document.createElement('div');
  document.body.append(page);
  root = createRoot(page);
});
afterEach(async () => {
  await act(async () => {
    root.unmount();
    await Promise.resolve();
  });
  document.body.replaceChildren();
});

it('has one tab stop, on the active choice', async () => {
  await show('light');
  expect(names('[role="radio"][tabindex="0"]')).toEqual(['Light']);
});

it.each([
  ['ArrowRight', 'Dark'],
  ['ArrowDown', 'Dark'],
  ['ArrowLeft', 'System'],
  ['ArrowUp', 'System'],
  ['Home', 'System'],
  ['End', 'Dark'],
])('moves the focus and the choice with %s', async (key, name) => {
  await show('light');
  focus('Light');
  expect(await press(key)).toBe(false);
  expect(document.activeElement).toBe(radio(name));
  expect(names('[aria-checked="true"]')).toEqual([name]);
  expect(names('[role="radio"][tabindex="0"]')).toEqual([name]);
});

it.each([' ', 'Enter'])('chooses the focused entry with "%s" when none is active', async (key) => {
  await show('unknown');
  focus('System');
  await press(key);
  expect(save.mock.calls).toEqual([['system']]);
  expect(names('[aria-checked="true"]')).toEqual(['System']);
});

it('saves the choice with the focus when the keys are faster than a save', async () => {
  let finish: () => void = () => undefined;
  save.mockImplementationOnce(
    () =>
      new Promise((resolve) => {
        finish = resolve;
      }),
  );
  await show('system');
  focus('System');
  await press('ArrowRight');
  await press('ArrowRight');
  expect(document.activeElement).toBe(radio('Dark'));
  await act(async () => {
    finish();
    await Promise.resolve();
  });
  expect(save.mock.calls).toEqual([['light'], ['dark']]);
  expect(names('[aria-checked="true"]')).toEqual(['Dark']);
});

it('says to a screen reader that a choice is saved at once', async () => {
  await show('light');
  const group = document.querySelector('[role="radiogroup"]');
  const description = document.getElementById(group?.getAttribute('aria-describedby') ?? '');
  expect(description?.textContent).toBe('text of choiceHint');
});
{% endraw %}{% endif %}