import type { ComponentProps, ReactElement } from 'react';
import { Platform } from 'react-native';
import { HeaderTitle } from 'expo-router/react-navigation';

const plainText = { role: undefined, 'aria-level': undefined };

function PlainBarTitle(props: ComponentProps<typeof HeaderTitle>): ReactElement {
  return <HeaderTitle {...props} {...plainText} />;
}

/**
 * Screen options for the title in the bar of the navigator. On the web the bar shows it as plain text,
 * because the page has its own `h1` with the same words. iOS and Android keep the title of the system.
 */
export function barTitleOptions(): { readonly headerTitle?: typeof PlainBarTitle } {
  return Platform.OS === 'web' ? { headerTitle: PlainBarTitle } : {};
}
