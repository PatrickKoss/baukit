import type { Theme } from 'expo-router';

type FontWeight = Theme['fonts']['regular']['fontWeight'];

interface SystemFace {
  readonly fontFamily?: undefined;
  readonly fontWeight?: FontWeight;
}

interface LoadedFace {
  readonly fontFamily: string;
  readonly fontWeight?: 'normal';
}

export type TextFace = SystemFace | LoadedFace;

export interface TextFaces {
  readonly regular: TextFace;
  readonly semibold: TextFace;
  readonly bold: TextFace;
}

/**
 * The fonts of every text in the app, the navigation included. For a font the app loads itself, give
 * each face its own file as `{ fontFamily: '...' }`. It takes no other `fontWeight`, because from 700 on
 * Android looks for a bold variant that `expo-font` never registers, and draws the text in a system font.
 */
export const textFaces: TextFaces = {
  regular: {},
  semibold: { fontWeight: '600' },
  bold: { fontWeight: '700' },
};
