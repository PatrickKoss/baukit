import {
  darkMode,
  expectReadyLocalData,
  openSignIn,
  PARTITION,
  signIn,
  STEP_TIMEOUT_MS,
  untilStored,
} from './pages.mjs';
import { FIRST } from './server.mjs';

function ofTheProfile(entries) {
  const { profileId, subject } = FIRST;
  return entries.filter(
    (entry) => entry.includes(profileId) || entry.includes(subject) || entry.startsWith(PARTITION),
  );
}

function textColor(page) {
  return page
    .getByText('App settings', { exact: true })
    .first()
    .evaluate((element) => getComputedStyle(element).color);
}

async function untilTextColor(page, description, accepts) {
  const deadline = Date.now() + STEP_TIMEOUT_MS;
  for (;;) {
    const color = await textColor(page);
    if (accepts(color)) return color;
    if (Date.now() > deadline) throw new Error(`${description}. The text is ${color}`);
    await page.waitForTimeout(100);
  }
}

export async function localData({ context, origin, step }) {
  step('sign in');
  const page = await openSignIn(context, origin);
  await signIn(page, FIRST);
  await expectReadyLocalData(page);

  step('save a preference');
  await page.goto(`${origin}/settings`);
  const light = await textColor(page);
  await darkMode(page).click();
  const dark = await untilTextColor(page, 'The app did not turn dark', (color) => color !== light);
  await untilStored(
    page,
    'The partition or the preference was not saved',
    ofTheProfile,
    (found) =>
      found.some((entry) => entry.startsWith(PARTITION)) &&
      found.some((entry) => entry.includes('-preferences/') && entry.includes(FIRST.profileId)),
  );

  step('reload');
  await page.reload();
  await untilTextColor(page, 'The app forgot the dark mode', (color) => color === dark);
  await page.goto(origin);
  await expectReadyLocalData(page);

  step('second tab');
  const secondTab = await context.newPage();
  await secondTab.goto(origin);
  await expectReadyLocalData(secondTab);

  step('delete the profile');
  await page.goto(`${origin}/delete-profile`);
  await page.getByRole('button', { name: 'Continue to confirmation' }).click();
  await page.getByRole('button', { name: 'Delete profile and sign-in account' }).click();
  await page.getByText('Your profile data and sign-in account have been deleted.').waitFor();
  await secondTab.getByTestId('sign-in-screen').waitFor();
  const isEmpty = (found) => found.length === 0;
  await untilStored(page, 'The deleted profile left data', ofTheProfile, isEmpty);
}
