{% raw %}import { fireEvent, render, screen } from '@testing-library/react-native';

jest.mock('./theme', () => {
  const theme = jest.requireActual<typeof import('./theme')>('./theme');
  return { ...theme, useTheme: () => ({ theme: theme.createTheme('light') }) };
});

import { englishErasureCopy as copy } from './delete-profile-copy';
import { initializeI18n } from './localization/i18n';
import { UnansweredErasure } from './unanswered-erasure';
import { UnansweredErasureContext } from './unanswered-erasure-context';

beforeAll(async () => {
  await initializeI18n('en');
});

it('deletes the data only after a press, and says so when that failed', async () => {
  const deleteUnansweredErasures = jest.fn(() => Promise.reject(new Error('locked')));
  const unanswered = { hasUnansweredErasure: true, deleteUnansweredErasures };
  await render(
    <UnansweredErasureContext value={unanswered}>
      <UnansweredErasure />
    </UnansweredErasureContext>,
  );
  expect(screen.getByText(copy.unanswered)).toBeTruthy();
  expect(deleteUnansweredErasures).not.toHaveBeenCalled();

  await fireEvent.press(screen.getByRole('button', { name: copy.deleteFromDevice }));

  expect(await screen.findByText(copy.deleteFromDeviceFailed)).toBeTruthy();
  expect(deleteUnansweredErasures).toHaveBeenCalledTimes(1);
});

it('is not shown without such data', async () => {
  await render(<UnansweredErasure />);
  expect(screen.queryByText(copy.unanswered)).toBeNull();
});{% endraw %}
