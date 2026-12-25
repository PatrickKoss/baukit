{% raw %}import type { ReactElement } from 'react';
import { StyleSheet, View } from 'react-native';
import TodayScreen from '../index';
import { WorkspacePicker } from '../../../src/navigation-shell';
import { useTheme } from '../../../src/theme';
export default function ItemsScreen(): ReactElement {
  const { theme } = useTheme();
  return (
    <View style={[styles.screen, { backgroundColor: theme.color.background }]}>
      <View style={{ padding: theme.space.medium, paddingBottom: 0 }}>
        <WorkspacePicker />
      </View>
      <TodayScreen />
    </View>
  );
}
const styles = StyleSheet.create({ screen: { flex: 1 } });
{% endraw -%}
