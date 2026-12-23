import { PixelRatio, Platform } from 'react-native';

import { productScreenStyles } from './screen-styles';
import { createTheme } from './theme';

afterEach(() => {
  jest.restoreAllMocks();
});

it.each([
  { os: 'android', fontScale: 1, lineHeight: 21 },
  { os: 'android', fontScale: 1.5, lineHeight: undefined },
  { os: 'ios', fontScale: 1.5, lineHeight: 21 },
] as const)(
  'gives muted text on $os at font scale $fontScale the line height $lineHeight',
  ({ os, fontScale, lineHeight }) => {
    jest.replaceProperty(Platform, 'OS', os);
    jest.spyOn(PixelRatio, 'getFontScale').mockReturnValue(fontScale);

    expect(productScreenStyles(createTheme('light')).muted.lineHeight).toBe(lineHeight);
  },
);
