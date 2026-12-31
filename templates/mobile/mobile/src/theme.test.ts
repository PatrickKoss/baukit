import { DarkTheme, DefaultTheme } from 'expo-router';
import { checkAccentPresets, checkContrast, validateTokens } from '@baukit/ui-tokens';

import { ACCENT_PRESETS } from './settings/accent-presets';
import {
  accentSurfaces,
  applyWebFocusColor,
  createNavigationTheme,
  createTheme,
  resolveThemeScheme,
  themeTokenSource,
} from './theme';

const lightTheme = createTheme('light');
const darkTheme = createTheme('dark');

describe('theme resolution', () => {
  it('follows changes to the OS scheme in system mode', () => {
    expect(resolveThemeScheme('system', 'dark')).toBe('dark');
    expect(resolveThemeScheme('system', 'light')).toBe('light');
  });

  it('keeps explicit light and dark modes when the OS scheme changes', () => {
    expect(resolveThemeScheme('light', 'dark')).toBe('light');
    expect(resolveThemeScheme('dark', 'light')).toBe('dark');
  });

  it.each([
    ['light', lightTheme],
    ['dark', darkTheme],
  ] as const)('provides a validated %s semantic token tree', (scheme, theme) => {
    expect(validateTokens(themeTokenSource)).toEqual([]);
    expect(checkContrast(themeTokenSource)).toEqual([]);
    expect(theme.scheme).toBe(scheme);
    expect(Object.values(theme.color).every((color) => color.length > 0)).toBe(true);
  });

  it('offers only colors that read on every surface', () => {
    expect(
      checkAccentPresets({
        presets: ACCENT_PRESETS,
        surfaces: { light: accentSurfaces('light'), dark: accentSurfaces('dark') },
      }),
    ).toEqual([]);
  });

  it('changes the accent colors and leaves the status and text colors alone', () => {
    const chosen = createTheme('light', { primary: 'plum', secondary: 'orange' });

    expect(chosen.color).toMatchObject({
      accent: '#7b2d8b',
      secondary: '#c2410c',
      error: lightTheme.color.error,
      text: lightTheme.color.text,
      background: lightTheme.color.background,
    });
  });

  it('maps semantic colors into the navigation theme', () => {
    const navigationTheme = createNavigationTheme(darkTheme);

    expect(navigationTheme.dark).toBe(true);
    expect(navigationTheme.colors).toMatchObject({
      background: darkTheme.color.background,
      card: darkTheme.color.surface,
      primary: darkTheme.color.accentText,
      text: darkTheme.color.text,
    });
    expect(navigationTheme.fonts).toEqual(DarkTheme.fonts);
  });

  it('keeps the default navigation fonts when textFaces has no fontFamily', () => {
    expect(createNavigationTheme(lightTheme).fonts).toEqual(DefaultTheme.fonts);
  });

  it('maps custom textFaces into the navigation theme fonts', () => {
    const custom = {
      ...lightTheme,
      font: {
        regular: { fontFamily: 'App-Regular' },
        semibold: { fontFamily: 'App-SemiBold' },
        bold: { fontFamily: 'App-Bold' },
      },
    };
    const navigationTheme = createNavigationTheme(custom);

    expect(navigationTheme.fonts).toEqual({
      regular: { fontFamily: 'App-Regular', fontWeight: 'normal' },
      medium: { fontFamily: 'App-SemiBold', fontWeight: 'normal' },
      bold: { fontFamily: 'App-Bold', fontWeight: 'normal' },
      heavy: { fontFamily: 'App-Bold', fontWeight: 'normal' },
    });
  });

  it('applies the focus color variable on web only', () => {
    const setProperty = jest.fn();
    const root = { style: { setProperty } };

    applyWebFocusColor(lightTheme.color.focus, 'web', root);
    expect(setProperty).toHaveBeenCalledWith('--app-focus-color', lightTheme.color.focus);

    applyWebFocusColor(darkTheme.color.focus, 'ios', root);
    expect(setProperty).toHaveBeenCalledTimes(1);
  });
});
