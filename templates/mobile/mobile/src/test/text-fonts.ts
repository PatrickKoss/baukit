import { StyleSheet, type TextStyle } from 'react-native';
import type { screen } from '@testing-library/react-native';

import type { TextFaces } from '../text-faces';

type Tree = ReturnType<typeof screen.toJSON>;
type Element = Extract<NonNullable<Tree>, { readonly props: unknown }>;

export const TEST_TEXT_FACES: TextFaces = {
  regular: { fontFamily: 'App-Regular' },
  semibold: { fontFamily: 'App-SemiBold' },
  bold: { fontFamily: 'App-Bold' },
};

const DEFAULT_ALLOWED: readonly string[] = [
  'App-Regular',
  'App-SemiBold',
  'App-Bold',
  'Menlo',
  'monospace',
];

const BOLD_WEIGHT = 700;

function isBold(style: unknown): boolean | undefined {
  const { fontWeight } = StyleSheet.flatten(style as TextStyle) ?? {};
  if (fontWeight === undefined) return undefined;
  return fontWeight === 'bold' || Number(fontWeight) >= BOLD_WEIGHT;
}

function resolvedFontFamily(style: unknown): string | undefined {
  if (style === undefined || style === null) return undefined;
  const flattened = StyleSheet.flatten(style as TextStyle);
  return typeof flattened.fontFamily === 'string' ? flattened.fontFamily : undefined;
}

function directText(children: Element['children']): string {
  return children
    .filter((child): child is string => typeof child === 'string')
    .join('')
    .trim();
}

function collectMissing(
  node: Element,
  allowed: ReadonlySet<string>,
  inheritedFamily: string | undefined,
  inheritedBold: boolean,
): string[] {
  const missing: string[] = [];
  if (node.type === 'Text') {
    const family = resolvedFontFamily(node.props['style']) ?? inheritedFamily;
    const bold = isBold(node.props['style']) ?? inheritedBold;
    const text = directText(node.children);
    if (text.length > 0 && (family === undefined || !allowed.has(family))) {
      missing.push(text);
    } else if (text.length > 0 && bold) {
      missing.push(`bold:${text}`);
    }
    for (const child of node.children) {
      if (typeof child !== 'string') {
        missing.push(...collectMissing(child, allowed, family, bold));
      }
    }
    return missing;
  }
  if (node.type === 'TextInput') {
    const family = resolvedFontFamily(node.props['style']);
    if (family === undefined || !allowed.has(family) || isBold(node.props['style']) === true) {
      const label: unknown =
        node.props['accessibilityLabel'] ?? node.props['placeholder'] ?? 'TextInput';
      missing.push(`TextInput:${String(label)}`);
    }
  }
  for (const child of node.children) {
    if (typeof child !== 'string') {
      missing.push(...collectMissing(child, allowed, undefined, false));
    }
  }
  return missing;
}

/**
 * Walks a rendered tree and returns every visible text or TextInput whose flattened style
 * (with inheritance from a parent Text) does not resolve to one of the allowed font families. A text
 * with a weight of 700 or more counts too, as `bold:<text>`: Android has no bold variant of a loaded font.
 */
export function textsWithoutFont(
  tree: Tree,
  allowed: readonly string[] = DEFAULT_ALLOWED,
): string[] {
  const allowedSet = new Set(allowed);
  const roots = tree === null ? [] : [tree].flat();
  return roots.flatMap((root) =>
    typeof root === 'string' ? [] : collectMissing(root, allowedSet, undefined, false),
  );
}
