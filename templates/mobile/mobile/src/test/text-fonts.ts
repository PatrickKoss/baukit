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

interface Look {
  readonly family: string | undefined;
  readonly bold: boolean;
}

const SYSTEM_LOOK: Look = { family: undefined, bold: false };

function resolvedLook(style: unknown, inherited: Look): Look {
  if (style === undefined || style === null) return inherited;
  const { fontFamily, fontWeight } = StyleSheet.flatten(style as TextStyle);
  return {
    family: fontFamily ?? inherited.family,
    bold:
      fontWeight === undefined
        ? inherited.bold
        : fontWeight === 'bold' || Number(fontWeight) >= BOLD_WEIGHT,
  };
}

function hasFont({ family }: Look, allowed: ReadonlySet<string>): boolean {
  return family !== undefined && allowed.has(family);
}

function directText(children: Element['children']): string {
  return children
    .filter((child): child is string => typeof child === 'string')
    .join('')
    .trim();
}

function missingInText(node: Element, look: Look, allowed: ReadonlySet<string>): string[] {
  const text = directText(node.children);
  if (text.length === 0) return [];
  if (!hasFont(look, allowed)) return [text];
  return look.bold ? [`bold:${text}`] : [];
}

function missingInInput(node: Element, allowed: ReadonlySet<string>): string[] {
  const look = resolvedLook(node.props['style'], SYSTEM_LOOK);
  if (hasFont(look, allowed) && !look.bold) return [];
  const label: unknown =
    node.props['accessibilityLabel'] ?? node.props['placeholder'] ?? 'TextInput';
  return [`TextInput:${String(label)}`];
}

function collectMissing(node: Element, allowed: ReadonlySet<string>, inherited: Look): string[] {
  const isText = node.type === 'Text';
  const look = isText ? resolvedLook(node.props['style'], inherited) : SYSTEM_LOOK;
  const missing = isText ? missingInText(node, look, allowed) : [];
  if (node.type === 'TextInput') missing.push(...missingInInput(node, allowed));
  for (const child of node.children) {
    if (typeof child !== 'string') missing.push(...collectMissing(child, allowed, look));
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
    typeof root === 'string' ? [] : collectMissing(root, allowedSet, SYSTEM_LOOK),
  );
}
