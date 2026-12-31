import { useContext, useEffect, useRef, type ReactElement } from 'react';
import { View, type ViewProps } from 'react-native';

import { KeyboardPageContext } from './keyboard-page.js';

/**
 * A text field and what belongs to it, such as its label, its error and the
 * button that sends it. While the field has the focus, the `KeyboardAwareView`
 * around it keeps the whole group above the keyboard. If the group is taller
 * than the space there, the field alone stays visible.
 */
export function KeyboardGroup(props: ViewProps): ReactElement {
  const viewRef = useRef<View>(null);
  const addGroup = useContext(KeyboardPageContext)?.addGroup;
  useEffect(() => (viewRef.current ? addGroup?.(viewRef.current) : undefined), [addGroup]);
  return <View {...props} ref={viewRef} />;
}
