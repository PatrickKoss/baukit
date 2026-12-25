import { useMemo, type PropsWithChildren, type ReactElement } from 'react';
import { SafeAreaInsetsContext, useSafeAreaInsets } from 'react-native-safe-area-context';

/** Tells the pages below a notice that starts at the top edge of the screen to leave out the top inset. */
export function BelowNotice({
  shown,
  children,
}: PropsWithChildren<{ readonly shown: boolean }>): ReactElement {
  const insets = useSafeAreaInsets();
  const below = useMemo(() => (shown ? { ...insets, top: 0 } : insets), [shown, insets]);
  return <SafeAreaInsetsContext.Provider value={below}>{children}</SafeAreaInsetsContext.Provider>;
}
