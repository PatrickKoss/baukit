/** Rendered text can be a little wider than measured, and would then end in an ellipsis. */
const ROUNDING_ROOM = 2;

interface BarRoom {
  readonly bar: number;
  /** The width of each label at scale 1. */
  readonly labels: readonly number[];
  /** Border and padding beside a label, both sides together. */
  readonly padding: number;
  readonly target: number;
  readonly smallest: number;
  readonly largest: number;
}

export interface BarFit {
  readonly scale: number;
  readonly widths: readonly number[];
}

function sum(values: readonly number[]): number {
  return values.reduce((total, value) => total + value, 0);
}

/** The largest scale up to `scale` at which entries of at least `target` width fit into the bar. */
function fittingScale(
  { bar, labels, padding, target }: Omit<BarRoom, 'smallest' | 'largest'>,
  scale: number,
): number {
  const wide = labels.filter((label) => label * scale + padding > target);
  if (wide.length === 0) return scale;
  const room = bar - target * (labels.length - wide.length);
  const next = Math.min(scale, (room - padding * wide.length) / sum(wide));
  if (wide.length === labels.length) return next;
  return fittingScale({ bar: room, labels: wide, padding, target }, next);
}

/**
 * Shares the bar. When the needs fit, the entries are equally wide, except for those that need more.
 * When they do not fit, the entries with the longest labels get less than they need.
 */
function shareBar(bar: number, needs: readonly number[]): number[] {
  const fits = sum(needs) <= bar;
  let left = bar;
  let entries = needs.length;
  for (const need of [...needs].sort((a, b) => (fits ? b - a : a - b))) {
    const share = left / entries;
    if (fits ? need <= share : need >= share) break;
    left -= need;
    entries -= 1;
  }
  const share = left / Math.max(1, entries);
  return needs.map((need) => (fits ? Math.max(need, share) : Math.min(need, share)));
}

/**
 * Fits the entries of a compact bar. Every entry stays inside the bar, then every label is complete,
 * then the labels are as large as `largest` allows. Below `smallest` a label ends in an ellipsis.
 */
export function fitBar({ bar, labels, padding, target, smallest, largest }: BarRoom): BarFit {
  const space = padding + ROUNDING_ROOM;
  const entry = Math.min(target, bar / Math.max(1, labels.length));
  const scale = Math.max(
    smallest,
    fittingScale({ bar, labels, padding: space, target: entry }, largest),
  );
  const needs = labels.map((label) => Math.max(entry, label * scale + space));
  return { scale, widths: shareBar(bar, needs) };
}
