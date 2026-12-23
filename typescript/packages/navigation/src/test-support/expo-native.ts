import { fireEvent, screen } from '@testing-library/react-native';
import { renderRouter } from 'expo-router/testing-library.js';

import { expoRoutes } from './expo-tree.js';

export async function tap(name: string): Promise<void> {
  const control = screen.getAllByLabelText(name).at(-1);
  if (control === undefined) throw new Error(`No control named ${name}.`);
  await fireEvent.press(control);
}

export async function press(name: string, heading: string): Promise<void> {
  await tap(name);
  expect(screen.getAllByRole('header').at(-1)).toHaveTextContent(heading);
}

export async function start(
  url: string,
  heading: string | RegExp,
  routes = expoRoutes,
): Promise<void> {
  await renderRouter(routes, { initialUrl: url });
  expect(await screen.findByRole('header', { name: heading })).toBeTruthy();
}
