import type { ReactNode } from 'react';
import { PixelRatio, Platform, type TextStyle, type ViewStyle } from 'react-native';
import {
  getNavigationBarLineHeight,
  NAVIGATION_BAR_DIMENSIONS,
  type NavigationBarMetrics,
} from './index.js';

export interface NavigationIconState {
  readonly active: boolean;
  readonly size: number;
}
export type NavigationIcon = (state: NavigationIconState) => ReactNode;
export interface NavigationTypography {
  readonly fontFamily?: string;
  readonly activeFontFamily?: string;
  readonly fontSize?: number;
  readonly barFontSize?: number;
  readonly subtitleFontSize?: number;
  readonly fontWeight?: TextStyle['fontWeight'];
  /** Defaults to 700 in the system font and to `fontWeight` in a font family of the app. */
  readonly activeFontWeight?: TextStyle['fontWeight'];
  readonly lineHeight?: number;
  readonly letterSpacing?: number;
}

export interface NavigationTheme {
  readonly background: string;
  readonly text: string;
  readonly muted: string;
  readonly danger: string;
  readonly activeBackground: string;
  readonly activeText: string;
  readonly ancestorText: string;
  readonly border: string;
  readonly focus: string;
  readonly radius: number;
  readonly spacing: number;
  readonly typography?: NavigationTypography;
}

export interface NavigationInsets {
  readonly top?: number;
  readonly bottom?: number;
  readonly left?: number;
  readonly right?: number;
}
export type Navigate<Route extends string> = (
  href: Route,
  options?: { readonly replace: boolean },
) => void;

const DEFAULT_FONT_SIZE = 14;
const DEFAULT_SUBTITLE_FONT_SIZE = 12;
export const MENU_WIDTH = 280;
export const MENU_EDGE = 8;

export function barMetrics(theme?: NavigationTheme): NavigationBarMetrics {
  return {
    ...(theme === undefined ? {} : { spacing: theme.spacing }),
    ...(theme?.typography?.barFontSize === undefined
      ? {}
      : { fontSize: theme.typography.barFontSize }),
    ...(theme?.typography?.lineHeight === undefined
      ? {}
      : { lineHeight: theme.typography.lineHeight }),
  };
}

function fontFamily(typography: NavigationTypography, selected: boolean): string | undefined {
  return selected ? (typography.activeFontFamily ?? typography.fontFamily) : typography.fontFamily;
}

function fontWeight(typography: NavigationTypography, selected: boolean): TextStyle['fontWeight'] {
  const weight = typography.fontWeight ?? '400';
  if (!selected) return weight;
  const systemFont = fontFamily(typography, selected) === undefined;
  return typography.activeFontWeight ?? (systemFont ? '700' : weight);
}

/**
 * The line height for a text with a fixed `lineHeight`. Android 14 and newer enlarge letters more than
 * a line, which cuts the lower part of g, j and p in some fonts. So with an enlarged font size on
 * Android the text gets the line height of its font.
 */
export function lineHeightStyle(lineHeight: number | undefined): TextStyle {
  const enlargedOnAndroid = Platform.OS === 'android' && PixelRatio.getFontScale() > 1;
  return enlargedOnAndroid ? { includeFontPadding: false } : { lineHeight };
}

export function textStyle(theme: NavigationTheme, selected = false): TextStyle {
  const typography = theme.typography ?? {};
  return {
    fontFamily: fontFamily(typography, selected),
    fontSize: typography.fontSize ?? DEFAULT_FONT_SIZE,
    fontWeight: fontWeight(typography, selected),
    ...lineHeightStyle(typography.lineHeight),
    letterSpacing: typography.letterSpacing,
  };
}

/** For a label of the compact bar, which draws at `scale` instead of at the text size of the system. */
export function barTextStyle(theme: NavigationTheme, selected: boolean, scale: number): TextStyle {
  const { barFontSize = NAVIGATION_BAR_DIMENSIONS.labelFontSize, letterSpacing } =
    theme.typography ?? {};
  return {
    ...textStyle(theme, selected),
    includeFontPadding: undefined,
    fontSize: barFontSize * scale,
    lineHeight: getNavigationBarLineHeight(barMetrics(theme)) * scale,
    letterSpacing: letterSpacing === undefined ? undefined : letterSpacing * scale,
  };
}

export function subtitleTextStyle(theme: NavigationTheme): TextStyle {
  return {
    ...textStyle(theme),
    color: theme.muted,
    fontSize: theme.typography?.subtitleFontSize ?? DEFAULT_SUBTITLE_FONT_SIZE,
  };
}

export function menuModalPadding(insets: NavigationInsets = {}): ViewStyle {
  const native = Platform.OS !== 'web';
  const edge = (inset: number | undefined): number => MENU_EDGE + (native ? (inset ?? 0) : 0);
  return {
    paddingTop: edge(insets.top),
    paddingBottom: edge(insets.bottom),
    paddingLeft: edge(insets.left),
    paddingRight: edge(insets.right),
  };
}
