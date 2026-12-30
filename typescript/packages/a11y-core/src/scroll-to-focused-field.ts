import { Keyboard, Platform, TextInput, type HostInstance, type ScrollView } from 'react-native';

type Scrollable = HostInstance & Pick<ScrollView, 'scrollTo'>;
type Measured = Pick<HostInstance, 'getBoundingClientRect'>;
type Span = Pick<DOMRect, 'top' | 'bottom' | 'height'>;

/** A `KeyboardAwareView` and the marked views inside it. */
export interface PageParts {
  readonly view: HostInstance;
  readonly groups: ReadonlySet<object>;
  readonly innerPages: ReadonlySet<object>;
}

/** The focused field with the groups around it that lie in the same scroll view, the outer first. */
interface FocusedField {
  readonly field: HostInstance;
  readonly groups: readonly Measured[];
  readonly scrollView: Scrollable;
}

const ROUNDING_DP = 0.5;

function currentField(): HostInstance | null {
  return TextInput.State.currentlyFocusedInput();
}

export function focusedFieldHeight(): number | undefined {
  return currentField()?.getBoundingClientRect().height;
}

export function isSameHeight(before: number | undefined, after: number | undefined): boolean {
  if (before === undefined || after === undefined) return before === after;
  return Math.abs(after - before) <= ROUNDING_DP;
}

function isScrollable(element: object): element is Scrollable {
  return 'scrollTo' in element && typeof element.scrollTo === 'function';
}

function focusedFieldOf({ view, groups, innerPages }: PageParts): FocusedField | null {
  const field = currentField();
  if (!field) return null;
  const passed: Measured[] = [];
  let found: FocusedField | null = null;
  for (let element = field.parentElement; element; element = element.parentElement) {
    if (element === view) return found;
    if (innerPages.has(element)) return null;
    if (groups.has(element)) passed.unshift(element);
    if (isScrollable(element)) found = { field, groups: [...passed], scrollView: element };
  }
  return null;
}

/** On iOS the keyboard lies over the scroll view, which only insets its content. */
function visibleSpan(scrollView: Scrollable): Span {
  const { top, bottom } = scrollView.getBoundingClientRect();
  const keyboard = Platform.OS === 'ios' ? Keyboard.metrics() : undefined;
  const visibleBottom = keyboard ? Math.min(bottom, keyboard.screenY) : bottom;
  return { top, bottom: visibleBottom, height: visibleBottom - top };
}

/**
 * Scrolls the outermost scroll view of a page until the largest group around
 * the focused text field that fits is visible, or else the field. What is
 * visible, or belongs to another page, stays. A field taller than the visible
 * part moves only with `alignsTallField`, and then to its top.
 */
export function scrollToFocusedField(page: PageParts, alignsTallField: boolean): void {
  const focused = focusedFieldOf(page);
  if (!focused) return;

  const { field, groups, scrollView } = focused;
  const visible = visibleSpan(scrollView);
  const fits = ({ height }: Span): boolean => height <= visible.height + ROUNDING_DP;
  const fieldSpan = field.getBoundingClientRect();
  const target = groups.map((group) => group.getBoundingClientRect()).find(fits) ?? fieldSpan;
  if (!fits(target) && !alignsTallField) return;

  const isAbove = target.top < visible.top - ROUNDING_DP;
  const isBelow = target.bottom > visible.bottom + ROUNDING_DP;
  if (!isAbove && !isBelow) return;

  const targetTop = scrollView.scrollTop + target.top - visible.top;
  const alignsBottom = isBelow && fits(target);
  scrollView.scrollTo({ y: alignsBottom ? targetTop + target.height - visible.height : targetTop });
}
