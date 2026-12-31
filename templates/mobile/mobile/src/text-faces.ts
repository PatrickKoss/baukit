import type { Theme } from 'expo-router';

export interface TextFace {
  readonly fontFamily?: string;
  readonly fontWeight?: Theme['fonts']['regular']['fontWeight'];
}

export interface TextFaces {
  readonly regular: TextFace;
  readonly semibold: TextFace;
  readonly bold: TextFace;
}

/**
 * The fonts of every text in the app, the navigation included. For a font the app loads itself, give
 * each face its own file as `{ fontFamily: '...' }` and leave out `fontWeight`: Android would otherwise
 * draw the text in a system font.
 */
export const textFaces: TextFaces = {
  regular: {},
  semibold: { fontWeight: '600' },
  bold: { fontWeight: '700' },
};
