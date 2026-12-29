import { act, cleanup, fireEvent, render, screen } from '@testing-library/react-native';
import { setStringAsync } from 'expo-clipboard';

import { initializeI18n } from '../localization/i18n';
import { SECRET, TOKEN } from '../test/permissions-api';
import { CreatedToken } from './created-token';

const COVER = '••••••••';
const LEAVE_MS = 2000;
const CREATED = { ...TOKEN, token: SECRET };

interface FakePicture {
  readonly setHidden: (hidden: boolean) => Promise<void>;
}
let mockPicture: FakePicture | null;
jest.mock('expo', () => {
  const expo = jest.requireActual<typeof import('expo')>('expo');
  return {
    ...expo,
    requireOptionalNativeModule: (name: string) =>
      name === 'RecentAppsPicture'
        ? mockPicture
        : expo.requireOptionalNativeModule<FakePicture>(name),
  };
});
jest.mock('expo-clipboard', () => ({ setStringAsync: jest.fn() }));
jest.mock('./recent-apps', () => jest.requireActual<object>('./recent-apps.android'));
jest.mock('../theme', () => {
  const theme = jest.requireActual<typeof import('../theme')>('../theme');
  return { ...theme, useTheme: () => ({ theme: theme.createTheme('light') }) };
});

let isPictureHidden = false;

function windowThatTakesTheMark(): FakePicture {
  return {
    setHidden: (hidden) => {
      isPictureHidden = hidden;
      return Promise.resolve();
    },
  };
}

function showToken() {
  return render(<CreatedToken created={CREATED} onDone={jest.fn()} />);
}

async function pass(milliseconds: number): Promise<void> {
  await act(async () => {
    await jest.advanceTimersByTimeAsync(milliseconds);
  });
}

beforeEach(async () => {
  await initializeI18n('en');
  jest.useFakeTimers();
  isPictureHidden = false;
  mockPicture = windowThatTakesTheMark();
  jest.mocked(setStringAsync).mockResolvedValue(true);
});
afterEach(async () => {
  await cleanup();
  await pass(LEAVE_MS);
  jest.useRealTimers();
});

it('draws the secret only after Android took the mark', async () => {
  let takeMark = (): void => undefined;
  mockPicture = {
    setHidden: () =>
      new Promise((resolve) => {
        takeMark = resolve;
      }),
  };
  await showToken();
  expect(screen.getByText(COVER)).toBeOnTheScreen();
  expect(screen.queryByText(SECRET)).toBeNull();

  await act(async () => {
    takeMark();
    await Promise.resolve();
  });
  expect(screen.getByText(SECRET)).toBeOnTheScreen();
});

it('keeps the mark until the page is drawn without the secret', async () => {
  const token = await showToken();
  await pass(0);
  expect(screen.getByText(SECRET)).toBeOnTheScreen();
  expect(isPictureHidden).toBe(true);

  await token.unmount();
  await pass(500);
  expect(isPictureHidden).toBe(true);
  await pass(LEAVE_MS);
  expect(isPictureHidden).toBe(false);
});

it('keeps the mark for a second token that follows at once', async () => {
  const first = await showToken();
  await pass(0);
  await first.unmount();
  await showToken();
  await pass(LEAVE_MS);
  expect(screen.getByText(SECRET)).toBeOnTheScreen();
  expect(isPictureHidden).toBe(true);
});

it.each([
  ['Android refuses the mark', { setHidden: () => Promise.reject(new Error('no activity')) }],
  ['the build has no native module', null],
])('keeps the secret covered but copies it when %s', async (_case, picture) => {
  mockPicture = picture;
  await showToken();
  await pass(0);
  expect(screen.getByText(COVER)).toBeOnTheScreen();
  expect(screen.queryByText(SECRET)).toBeNull();

  await fireEvent.press(screen.getByRole('button', { name: 'Copy token' }));
  await pass(0);
  expect(setStringAsync).toHaveBeenCalledWith(SECRET);
  expect(screen.getByText('The token is copied.')).toBeOnTheScreen();
});

it.each([
  [
    'can be selected',
    SECRET,
    windowThatTakesTheMark(),
    'Copying did not work. Select the token and copy it.',
  ],
  [
    'stays covered',
    COVER,
    null,
    'Copying did not work. Try again. If it keeps failing, revoke this token and create a new one.',
  ],
])('says what helps when copying fails and the secret %s', async (_case, shown, picture, text) => {
  jest.mocked(setStringAsync).mockResolvedValue(false);
  mockPicture = picture;
  await showToken();
  await pass(0);
  expect(screen.getByText(shown)).toBeOnTheScreen();

  await fireEvent.press(screen.getByRole('button', { name: 'Copy token' }));
  await pass(0);
  expect(screen.getByText(text)).toBeOnTheScreen();
});
