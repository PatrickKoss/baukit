{% raw %}import type { ReactElement } from 'react';
import { Stack } from 'expo-router';
import { pageOfOneRecord } from '@baukit/navigation/expo-router';

export const unstable_settings = { initialRouteName: 'items' };

export default function WorkspaceLayout(): ReactElement {
  return <Stack screenOptions={{ headerShown: false }} screenLayout={pageOfOneRecord} />;
}
{% endraw -%}
