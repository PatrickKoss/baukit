{% raw %}import type { ReactElement } from 'react';
import { StyleSheet, Text, View } from 'react-native';
import { useTranslation } from 'react-i18next';

import { WorkspacePicker } from '../../../src/navigation-shell';
import { useTheme } from '../../../src/theme';
export default function PrivacyScreen(): ReactElement {
  const { theme } = useTheme();
  const { t } = useTranslation('settings');
  return (
    <View
      style={[
        styles.screen,
        {
          backgroundColor: theme.color.background,
          padding: theme.space.medium,
        },
      ]}
    >
      <WorkspacePicker />
      <Text accessibilityRole="header" style={{ ...theme.font.regular, color: theme.color.text }}>
        {t('privacyPage.title')}
      </Text>
      <Text style={{ ...theme.font.regular, color: theme.color.text }}>
        {t('privacyPage.detail')}
      </Text>
    </View>
  );
}
const styles = StyleSheet.create({ screen: { flex: 1, gap: 16 } });
{% endraw -%}
