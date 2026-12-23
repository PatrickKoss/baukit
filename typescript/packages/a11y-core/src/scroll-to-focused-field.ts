import { TextInput, type HostInstance, type ScrollView } from 'react-native';

type Scrollable = HostInstance & Pick<ScrollView, 'scrollTo'>;

const ROUNDING_DP = 0.5;

function focusedField(): HostInstance | null {
  return TextInput.State.currentlyFocusedInput();
}

function isScrollable(element: object): element is Scrollable {
  return 'scrollTo' in element && typeof element.scrollTo === 'function';
}

function outermostScrollView(field: HostInstance, page: HostInstance): Scrollable | null {
  let outermost: Scrollable | null = null;
  for (let element = field.parentElement; element; element = element.parentElement) {
    if (element === page) return outermost;
    if (isScrollable(element)) outermost = element;
  }
  return null;
}

/**
 * Scrolls the outermost scroll view of `page` until the focused text field is
 * visible. A field that is visible, or that belongs to another page, stays.
 */
export function scrollToFocusedField(page: HostInstance): void {
  const field = focusedField();
  const scrollView = field && outermostScrollView(field, page);
  if (!scrollView) return;

  const visible = scrollView.getBoundingClientRect();
  const target = field.getBoundingClientRect();
  const isAbove = target.top < visible.top - ROUNDING_DP;
  const isBelow = target.bottom > visible.bottom + ROUNDING_DP;
  if (!isAbove && !isBelow) return;

  const fieldTop = scrollView.scrollTop + target.top - visible.top;
  const alignsBottom = isBelow && target.height <= visible.height;
  scrollView.scrollTo({ y: alignsBottom ? fieldTop + target.height - visible.height : fieldTop });
}
