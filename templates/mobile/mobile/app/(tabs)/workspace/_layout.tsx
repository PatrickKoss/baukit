{% raw %}import type { ReactElement } from 'react';
import { Stack } from 'expo-router';

export const unstable_settings = { initialRouteName: 'items' };

export default function WorkspaceLayout(): ReactElement {
  return <Stack screenOptions={{ headerShown: false }} />;
}
{% endraw -%}
