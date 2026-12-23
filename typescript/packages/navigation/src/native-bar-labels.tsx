import { useState, type ReactNode } from 'react';
import {
  Platform,
  StyleSheet,
  Text,
  View,
  type LayoutChangeEvent,
  type ViewStyle,
} from 'react-native';
import { fitBar } from './bar-fit.js';
import { NAVIGATION_BAR_DIMENSIONS } from './index.js';
import { targetSize } from './native-primitives.js';
import { barTextStyle, type NavigationTheme } from './native-theme.js';

const SIDE_PADDING =
  2 * (NAVIGATION_BAR_DIMENSIONS.targetBorder + NAVIGATION_BAR_DIMENSIONS.barTargetPadding);
const NORMAL_SCALE = 1;

export interface BarLabels {
  /** How much larger than its normal size each label is drawn. */
  readonly scale: number;
  /** The target size of the platform, or less when so many entries would not fit. */
  readonly minWidth: number;
  readonly entryStyle: (index: number) => ViewStyle;
  readonly onLayout: (event: LayoutChangeEvent) => void;
  /** Hidden copies of the labels that report their widths. */
  readonly copies: ReactNode;
}

function copyKey(label: string, active: boolean): string {
  return `${active ? 'active' : 'normal'} ${label}`;
}

function widestLabel(widths: ReadonlyMap<string, number>, label: string): number | undefined {
  const normal = widths.get(copyKey(label, false));
  const active = widths.get(copyKey(label, true));
  return normal === undefined || active === undefined ? undefined : Math.max(normal, active);
}

function LabelCopies({
  labels,
  theme,
  onWidth,
}: {
  readonly labels: readonly string[];
  readonly theme: NavigationTheme;
  readonly onWidth: (key: string, width: number) => void;
}): ReactNode {
  return (
    <View
      style={styles.copies}
      accessible={false}
      accessibilityElementsHidden
      importantForAccessibility="no-hide-descendants"
      aria-hidden
    >
      {[...new Set(labels)].flatMap((label) =>
        [false, true].map((active) => {
          const key = copyKey(label, active);
          return (
            <Text
              key={key}
              allowFontScaling={false}
              numberOfLines={1}
              style={[styles.copy, barTextStyle(theme, active, NORMAL_SCALE)]}
              onLayout={(event) => {
                onWidth(key, event.nativeEvent.layout.width);
              }}
            >
              {label}
            </Text>
          );
        }),
      )}
    </View>
  );
}

/**
 * Fits the labels of the compact bar. They follow the text size of the system as far as every entry
 * stays inside the bar. The widths count each label in its wider style, so they stay the same when
 * another section opens. A browser scales the whole page instead, so nothing is measured there.
 */
export function useBarLabels(
  labels: readonly string[],
  theme: NavigationTheme,
  { width, fontScale }: { readonly width: number; readonly fontScale: number },
): BarLabels {
  const [measuredBar, setBar] = useState(0);
  const bar = measuredBar > 0 ? measuredBar : width;
  const [widths, setWidths] = useState<ReadonlyMap<string, number>>(new Map());
  const measured = labels.flatMap((label) => widestLabel(widths, label) ?? []);
  const isMeasured = measuredBar > 0 && measured.length === labels.length;
  const smallest = Math.min(NORMAL_SCALE, fontScale);
  const fit = isMeasured
    ? fitBar({
        bar,
        labels: measured,
        padding: SIDE_PADDING,
        target: targetSize(),
        smallest,
        largest: fontScale,
      })
    : { scale: smallest, widths: [] };
  return {
    scale: fit.scale,
    minWidth: Math.min(targetSize(), bar / labels.length),
    entryStyle: (index) => {
      const entry = fit.widths[index];
      return entry === undefined ? styles.equalEntry : { width: entry };
    },
    onLayout: (event) => {
      setBar(event.nativeEvent.layout.width);
    },
    copies:
      Platform.OS === 'web' ? null : (
        <LabelCopies
          labels={labels}
          theme={theme}
          onWidth={(key, width) => {
            setWidths((last) => (last.get(key) === width ? last : new Map(last).set(key, width)));
          }}
        />
      ),
  };
}

const styles = StyleSheet.create({
  equalEntry: { flex: 1, minWidth: 0 },
  /** In a row, a text with an absolute position is as wide as its content. */
  copies: { position: 'absolute', flexDirection: 'row', width: 0, height: 0, overflow: 'hidden' },
  copy: { position: 'absolute' },
});
