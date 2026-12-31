import { useContext, useEffect, type ReactElement, type Ref } from 'react';
import {
  ScrollView,
  type LayoutChangeEvent,
  type NativeScrollEvent,
  type NativeSyntheticEvent,
  type ScrollViewProps,
} from 'react-native';

import { keyboardAwareScrollProps } from './keyboard-aware-view.js';
import { KeyboardPageContext } from './keyboard-page.js';

export interface KeyboardAwareScrollViewProps extends ScrollViewProps {
  readonly ref?: Ref<ScrollView>;
}

/**
 * The outermost vertical `ScrollView` inside a `KeyboardAwareView`, with
 * `keyboardAwareScrollProps` already set. While the keyboard is open it follows
 * the focused text field and its `KeyboardGroup` when the field grows or the
 * content around it changes. After a scroll by hand it stays until somebody types,
 * the field has a new height, a field gets the focus or the keyboard opens again.
 *
 * For a list, return it from `renderScrollComponent`.
 */
export function KeyboardAwareScrollView({
  onContentSizeChange,
  onLayout,
  onScrollBeginDrag,
  ...props
}: KeyboardAwareScrollViewProps): ReactElement {
  const page = useContext(KeyboardPageContext);
  const addScrollView = page?.addScrollView;
  useEffect(() => addScrollView?.(), [addScrollView]);

  return (
    <ScrollView
      {...keyboardAwareScrollProps}
      {...props}
      {...(page?.isHeld === true ? { scrollsChildToFocus: false } : {})}
      onContentSizeChange={(width: number, height: number) => {
        page?.follow();
        onContentSizeChange?.(width, height);
      }}
      onLayout={(event: LayoutChangeEvent) => {
        page?.follow();
        onLayout?.(event);
      }}
      onScrollBeginDrag={(event: NativeSyntheticEvent<NativeScrollEvent>) => {
        page?.hold();
        onScrollBeginDrag?.(event);
      }}
    />
  );
}
