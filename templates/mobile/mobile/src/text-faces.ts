import type { TextStyle } from 'react-native';

export type TextFace = Readonly<Pick<TextStyle, 'fontFamily' | 'fontWeight'>>;

export interface TextFaces {
  readonly regular: TextFace;
  readonly semibold: TextFace;
  readonly bold: TextFace;
}

/**
 * Text faces used by generated screens and navigation bars.
 * Replace a fragment with `{ fontFamily: '...' }` without `fontWeight` when loading custom font files.
 */
export const textFaces: TextFaces = {
  regular: {},
  semibold: { fontWeight: '600' },
  bold: { fontWeight: '700' },
};
