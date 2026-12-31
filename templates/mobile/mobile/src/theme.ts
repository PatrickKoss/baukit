import {
  createContext,
  createElement,
  type PropsWithChildren,
  useContext,
  useEffect,
  useMemo,
  useSyncExternalStore,
  type ReactElement,
} from 'react';
import { DarkTheme, DefaultTheme, ThemeProvider as NavigationThemeProvider } from 'expo-router';
import type { Theme as NavigationTheme } from 'expo-router';
import { NavigationBar } from 'expo-navigation-bar';
import { Appearance, Platform, StatusBar } from 'react-native';
import type { AppearanceValues } from '@baukit/preferences-core';
import { deriveAccentRoles, parseTokens, type DesignTokens } from '@baukit/ui-tokens';

import type { ThemePreference } from './app-preferences';
import { defaultAppearance, presetColor } from './settings/appearance';
import { textFaces, type TextFace, type TextFaces } from './text-faces';
import { tokens } from './tokens';

export type ResolvedThemeScheme = Exclude<ThemePreference, 'system'>;

export interface AppTheme {
  readonly scheme: ResolvedThemeScheme;
  readonly color: {
    readonly background: string;
    readonly surface: string;
    readonly text: string;
    readonly muted: string;
    /** The background of a primary button. Text on it is `onAccent`. */
    readonly accent: string;
    readonly onAccent: string;
    /** The accent color for text and links. */
    readonly accentText: string;
    /** The accent color for icons and borders. */
    readonly accentControl: string;
    readonly secondary: string;
    readonly onSecondary: string;
    /** The secondary color for icons and borders. */
    readonly secondaryControl: string;
    readonly border: string;
    readonly error: string;
    readonly focus: string;
  };
  readonly space: {
    readonly small: number;
    readonly medium: number;
    readonly large: number;
  };
  readonly radius: {
    readonly button: number;
    readonly card: number;
  };
  readonly font: TextFaces;
}

export interface ThemeContextValue {
  readonly mode: ThemePreference;
  readonly resolvedScheme: ResolvedThemeScheme;
  readonly theme: AppTheme;
  readonly navigationTheme: NavigationTheme;
  readonly appearance: AppearanceValues;
  readonly setAppearance: (patch: Partial<AppearanceValues>) => Promise<void>;
}

export interface AppThemeProviderProps extends PropsWithChildren {
  readonly appearance: AppearanceValues;
  readonly persistAppearance: (patch: Partial<AppearanceValues>) => Promise<void>;
}

export const themeTokenSource = {
  color: {
    background: {
      primary: {
        light: tokens.color.background.primary.light,
        dark: tokens.color.background.primary.dark,
      },
      surface: { light: '#f4f6f8', dark: '#1c1f23' },
      accent: {
        light: tokens.color.background.accent.light,
        dark: tokens.color.background.accent.dark,
      },
    },
    text: {
      primary: {
        light: tokens.color.text.primary.light,
        dark: tokens.color.text.primary.dark,
      },
      muted: { light: '#59636e', dark: '#b3bbc4' },
      onAccent: {
        light: tokens.color.text.onAccent.light,
        dark: tokens.color.text.onAccent.dark,
      },
    },
    border: {
      default: { light: '#d8dde3', dark: '#46505a' },
    },
    feedback: {
      error: { light: '#b42318', dark: '#ff8a80' },
    },
    focus: {
      ring: { light: '#111111', dark: '#ffffff' },
    },
  },
  typography: tokens.typography,
  space: tokens.space,
  radius: tokens.radius,
  motion: tokens.motion,
  elevation: tokens.elevation,
  contrastPairs: [
    {
      foreground: 'color.text.primary',
      background: 'color.background.primary',
    },
    {
      foreground: 'color.text.onAccent',
      background: 'color.background.accent',
    },
  ],
} satisfies DesignTokens;

parseTokens(themeTokenSource);

/** Every background of this app that accent text and accent borders sit on. */
export function accentSurfaces(scheme: ResolvedThemeScheme): readonly string[] {
  const { background } = themeTokenSource.color;
  return [background.primary[scheme], background.surface[scheme]];
}

export function createTheme(
  scheme: ResolvedThemeScheme,
  { primary, secondary }: Pick<AppearanceValues, 'primary' | 'secondary'> = defaultAppearance,
): AppTheme {
  const colors = themeTokenSource.color;
  const surfaces = accentSurfaces(scheme);
  const accent = deriveAccentRoles({ color: presetColor(primary, scheme), mode: scheme, surfaces });
  const second = deriveAccentRoles({
    color: presetColor(secondary, scheme),
    mode: scheme,
    surfaces,
  });
  return {
    scheme,
    color: {
      background: colors.background.primary[scheme],
      surface: colors.background.surface[scheme],
      text: colors.text.primary[scheme],
      muted: colors.text.muted[scheme],
      accent: accent.fill,
      onAccent: accent.onFill,
      accentText: accent.text,
      accentControl: accent.control,
      secondary: second.fill,
      onSecondary: second.onFill,
      secondaryControl: second.control,
      border: colors.border.default[scheme],
      error: colors.feedback.error[scheme],
      focus: colors.focus.ring[scheme],
    },
    space: {
      small: tokens.space.small,
      medium: tokens.space.medium,
      large: 24,
    },
    radius: {
      button: tokens.radius.small,
      card: 12,
    },
    font: textFaces,
  };
}

function darkDevice(): MediaQueryList {
  return window.matchMedia('(prefers-color-scheme: dark)');
}

function subscribeToDeviceScheme(onChange: () => void): () => void {
  if (Platform.OS === 'web') {
    const query = darkDevice();
    query.addEventListener('change', onChange);
    return () => {
      query.removeEventListener('change', onChange);
    };
  }
  const subscription = Appearance.addChangeListener(onChange);
  return () => {
    subscription.remove();
  };
}

function deviceScheme(): ReturnType<typeof Appearance.getColorScheme> {
  if (Platform.OS === 'web') {
    return darkDevice().matches ? 'dark' : 'light';
  }
  return Appearance.getColorScheme();
}

/**
 * The look of the device. In a browser every subscriber watches a query of its own that nothing reads, because Chromium
 * sends no change event on a query whose `matches` was read after the change and before the next frame
 * (https://chromium.googlesource.com/chromium/src/+/refs/heads/main/third_party/blink/renderer/core/css/media_query_list.cc).
 * `Appearance` and `useColorScheme` of React Native for Web read and watch one query for the whole app.
 */
export function useDeviceScheme(): ReturnType<typeof Appearance.getColorScheme> {
  return useSyncExternalStore(subscribeToDeviceScheme, deviceScheme);
}

export function resolveThemeScheme(
  mode: ThemePreference,
  systemScheme: ReturnType<typeof Appearance.getColorScheme>,
): ResolvedThemeScheme {
  if (mode !== 'system') {
    return mode;
  }
  return systemScheme === 'dark' ? 'dark' : 'light';
}

type NavigationFont = NavigationTheme['fonts']['regular'];
type NavigationFontWeight = NavigationFont['fontWeight'];

const NAVIGATION_FONT_WEIGHTS: ReadonlySet<string> = new Set<NavigationFontWeight>([
  'normal',
  'bold',
  '100',
  '200',
  '300',
  '400',
  '500',
  '600',
  '700',
  '800',
  '900',
]);

function isNavigationFontWeight(value: unknown): value is NavigationFontWeight {
  return typeof value === 'string' && NAVIGATION_FONT_WEIGHTS.has(value);
}

function navigationFont(face: TextFace, fallback: NavigationFont): NavigationFont {
  if (face.fontFamily === undefined) {
    return fallback;
  }
  const fontWeight: NavigationFontWeight = isNavigationFontWeight(face.fontWeight)
    ? face.fontWeight
    : 'normal';
  return { fontFamily: face.fontFamily, fontWeight };
}

export function createNavigationTheme(theme: AppTheme): NavigationTheme {
  const base = theme.scheme === 'dark' ? DarkTheme : DefaultTheme;
  return {
    ...base,
    colors: {
      primary: theme.color.accentText,
      background: theme.color.background,
      card: theme.color.surface,
      text: theme.color.text,
      border: theme.color.border,
      notification: theme.color.error,
    },
    fonts: {
      regular: navigationFont(theme.font.regular, base.fonts.regular),
      medium: navigationFont(theme.font.semibold, base.fonts.medium),
      bold: navigationFont(theme.font.bold, base.fonts.bold),
      heavy: navigationFont(theme.font.bold, base.fonts.heavy),
    },
  };
}

interface FocusStyleTarget {
  readonly style: {
    setProperty(name: string, value: string): void;
  };
}

export function applyWebFocusColor(
  focusColor: string,
  platform: string = Platform.OS,
  root: FocusStyleTarget | undefined = typeof document === 'undefined'
    ? undefined
    : document.documentElement,
): void {
  if (platform === 'web') {
    root?.style.setProperty('--app-focus-color', focusColor);
  }
}

function applyNativeColorScheme(mode: ThemePreference): void {
  if (Platform.OS !== 'web') {
    Appearance.setColorScheme(mode === 'system' ? 'unspecified' : mode);
  }
}

const ThemeContext = createContext<ThemeContextValue | undefined>(undefined);

export function AppThemeProvider({
  appearance,
  children,
  persistAppearance,
}: AppThemeProviderProps): ReactElement {
  const systemScheme = useDeviceScheme();
  const { mode, primary, secondary } = appearance;
  const resolvedScheme = resolveThemeScheme(mode, systemScheme);
  const theme = useMemo(
    () => createTheme(resolvedScheme, { primary, secondary }),
    [primary, resolvedScheme, secondary],
  );
  const navigationTheme = useMemo(() => createNavigationTheme(theme), [theme]);

  useEffect(() => {
    applyNativeColorScheme(mode);
  }, [mode]);

  useEffect(() => {
    StatusBar.setBarStyle(resolvedScheme === 'dark' ? 'light-content' : 'dark-content', true);
    if (Platform.OS === 'android') {
      NavigationBar.setStyle(resolvedScheme === 'dark' ? 'light' : 'dark');
    }
  }, [resolvedScheme]);

  useEffect(() => {
    applyWebFocusColor(theme.color.focus);
  }, [theme.color.focus]);

  const value = useMemo<ThemeContextValue>(
    () => ({
      appearance,
      mode,
      navigationTheme,
      resolvedScheme,
      setAppearance: persistAppearance,
      theme,
    }),
    [appearance, mode, navigationTheme, persistAppearance, resolvedScheme, theme],
  );

  return createElement(NavigationThemeProvider, {
    value: navigationTheme,
    children: createElement(ThemeContext.Provider, { value }, children),
  });
}

export function useTheme(): ThemeContextValue {
  const value = useContext(ThemeContext);
  if (value === undefined) {
    throw new Error('useTheme must be used within AppThemeProvider.');
  }
  return value;
}
