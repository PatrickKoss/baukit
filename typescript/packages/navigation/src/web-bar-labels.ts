import { useLayoutEffect, type RefObject } from 'react';
import { fitBar } from './bar-fit.js';
import { NAVIGATION_BAR_DIMENSIONS, NAVIGATION_DIMENSIONS } from './index.js';

const LABEL_SCALE = '--bk-navigation-label-scale';
const COLUMNS = '--bk-navigation-columns';

function pixels(value: string): number {
  return Number.parseFloat(value) || 0;
}

/** The labels at the text size of the browser, each in the weight of the open section. */
function measureLabels(navigation: HTMLElement): { widths: number[]; fontSize: number } {
  const labels = [...navigation.querySelectorAll<HTMLElement>('.bk-navigation-label')];
  const lastScale = navigation.style.getPropertyValue(LABEL_SCALE);
  navigation.style.removeProperty(LABEL_SCALE);
  navigation.dataset['measuring'] = 'true';
  const widths = labels.map((label) => label.getBoundingClientRect().width);
  const fontSize = labels[0] === undefined ? 0 : pixels(getComputedStyle(labels[0]).fontSize);
  delete navigation.dataset['measuring'];
  navigation.style.setProperty(LABEL_SCALE, lastScale);
  return { widths, fontSize };
}

function fitLabels(navigation: HTMLElement): void {
  const { widths: labels, fontSize } = measureLabels(navigation);
  const { paddingLeft, paddingRight } = getComputedStyle(navigation);
  const bar = navigation.clientWidth - pixels(paddingLeft) - pixels(paddingRight);
  if (bar <= 0 || fontSize === 0) return;
  const { scale, widths } = fitBar({
    bar,
    labels,
    padding: 2 * NAVIGATION_BAR_DIMENSIONS.barTargetPadding,
    target: NAVIGATION_DIMENSIONS.target,
    smallest: Math.min(1, NAVIGATION_BAR_DIMENSIONS.labelFontSize / fontSize),
    largest: 1,
  });
  navigation.style.setProperty(LABEL_SCALE, String(scale));
  navigation.style.setProperty(
    COLUMNS,
    widths
      .map((width) => `minmax(${String(NAVIGATION_DIMENSIONS.target)}px, ${String(width)}fr)`)
      .join(' '),
  );
}

/**
 * Keeps every label of the compact bar readable when the browser enlarges text. `labels` names the
 * entries, so the bar is measured again when one of them changes.
 */
export function useBarLabels(
  navigationRef: RefObject<HTMLElement | null>,
  bar: boolean,
  labels: string,
): void {
  useLayoutEffect(() => {
    const navigation = navigationRef.current;
    if (!bar || navigation === null) return;
    fitLabels(navigation);
    if (typeof ResizeObserver === 'undefined') return;
    let frame = 0;
    const observer = new ResizeObserver(() => {
      cancelAnimationFrame(frame);
      frame = requestAnimationFrame(() => {
        fitLabels(navigation);
      });
    });
    observer.observe(navigation);
    for (const label of navigation.querySelectorAll('.bk-navigation-label'))
      observer.observe(label);
    return () => {
      cancelAnimationFrame(frame);
      observer.disconnect();
      navigation.style.removeProperty(LABEL_SCALE);
      navigation.style.removeProperty(COLUMNS);
    };
  }, [navigationRef, bar, labels]);
}
