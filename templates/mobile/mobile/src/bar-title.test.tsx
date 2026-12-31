import { render, screen } from '@testing-library/react-native';
import { DefaultTheme, ThemeProvider } from 'expo-router/react-navigation';
import { Platform } from 'react-native';

import { barTitleOptions } from './bar-title';

it('shows the title in the bar as plain text on the web', async () => {
  jest.replaceProperty(Platform, 'OS', 'web');
  const { headerTitle: BarTitle } = barTitleOptions();
  if (BarTitle === undefined) throw new Error('The web needs its own title');
  await render(
    <ThemeProvider value={DefaultTheme}>
      <BarTitle tintColor="#123456">Activity</BarTitle>
    </ThemeProvider>,
  );

  const title = screen.getByText('Activity');
  expect(title).toHaveStyle({ color: '#123456' });
  expect(title).not.toHaveProp('role', 'heading');
  expect(title).not.toHaveProp('aria-level', '1');
});

it.each(['ios', 'android'] as const)('keeps the title of the system on %s', (os) => {
  jest.replaceProperty(Platform, 'OS', os);
  expect(barTitleOptions()).toEqual({});
});
