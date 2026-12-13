import { type ReactElement, useEffect, useRef } from 'react';
import { ActivityIndicator, Platform, ScrollView, StyleSheet, Text, View } from 'react-native';
import { useRouteHeadingFocus } from '@baukit/a11y-core';
import { useAsyncData } from '@baukit/async/react';
import { useFocusEffect } from 'expo-router';
import { useTranslation } from 'react-i18next';

import { useAnalyticsConsent } from '../../src/app-shell';
import { listItems, type Item } from '../../src/api';
import { checkText } from '../../src/domain/limits';
import { useTheme, type AppTheme } from '../../src/theme';
import { AnalyticsChoice } from '../../src/settings/analytics-choice';

import { PRODUCT_NAME } from '../../src/product';

const routeHeadingFocusProps = Platform.OS === 'web' ? { tabIndex: -1 } : {};

type Styles = ReturnType<typeof createStyles>;

interface ItemsState {
  readonly items: readonly Item[];
  readonly error: string | undefined;
  readonly loading: boolean;
}

async function loadItems(): Promise<readonly Item[]> {
  const items = await listItems();
  for (const item of items) {
    checkText('item.name', item.name);
  }
  return items;
}

function useItems(): ItemsState {
  const { state, latest = [] } = useAsyncData(loadItems);
  return {
    items: latest,
    error: state.status === 'failed' ? 'Could not load items.' : undefined,
    loading: state.status === 'running',
  };
}

function ItemsCard({
  state,
  styles,
  accent,
}: {
  readonly state: ItemsState;
  readonly styles: Styles;
  readonly accent: string;
}): ReactElement {
  const { t } = useTranslation(['bootstrap', 'home']);
  const { items, error, loading } = state;
  return (
    <View style={styles.card}>
      <Text style={styles.sectionTitle}>{t('itemsTitle', { ns: 'home' })}</Text>
      {loading ? (
        <View style={styles.loading}>
          <ActivityIndicator color={accent} />
          <Text style={styles.muted}>{t('loadingItems', { ns: 'bootstrap' })}</Text>
        </View>
      ) : null}
      {error === undefined ? null : <Text style={styles.error}>{error}</Text>}
      {!loading && error === undefined && items.length === 0 ? (
        <Text style={styles.muted}>{t('emptyItems', { ns: 'home' })}</Text>
      ) : null}
      {items.map((item) => (
        <View key={item.id} style={styles.item}>
          <Text style={styles.itemName}>{item.name}</Text>
          <Text style={styles.itemId}>{item.id}</Text>
        </View>
      ))}
    </View>
  );
}

export default function TodayScreen(): ReactElement {
  const { theme } = useTheme();
  const styles = createStyles(theme);
  const itemsState = useItems();
  const headingRef = useRef<Text>(null);
  const { analytics, consent } = useAnalyticsConsent();
  const { items, loading } = itemsState;
  const viewedCount = loading ? undefined : items.length;

  useEffect(() => {
    if (consent !== 'granted' || viewedCount === undefined) return;
    analytics?.capture({ name: 'items_viewed', properties: { count: viewedCount } });
  }, [analytics, consent, viewedCount]);

  useFocusEffect(useRouteHeadingFocus(headingRef, !loading));

  return (
    <View style={styles.safeArea}>
      <ScrollView contentContainerStyle={styles.page}>
        <Text style={styles.eyebrow}>BAUKIT MOBILE</Text>
        <Text
          ref={headingRef}
          accessibilityRole="header"
          style={styles.title}
          {...routeHeadingFocusProps}
        >
          {PRODUCT_NAME}
        </Text>
        <Text style={styles.subtitle}>Items from the shared backend API</Text>

        <ItemsCard state={itemsState} styles={styles} accent={theme.color.accentControl} />

        {consent === 'unknown' ? (
          <View style={styles.settings}>
            <AnalyticsChoice />
          </View>
        ) : null}
      </ScrollView>
    </View>
  );
}

function createStyles(theme: AppTheme) {
  return StyleSheet.create({
    safeArea: { flex: 1, backgroundColor: theme.color.background },
    page: { gap: theme.space.medium, padding: theme.space.large },
    eyebrow: { color: theme.color.accentText, fontSize: 12, fontWeight: '700', letterSpacing: 1.5 },
    title: { color: theme.color.text, fontSize: 34, fontWeight: '700' },
    subtitle: { color: theme.color.muted, fontSize: 16 },
    card: {
      gap: theme.space.small,
      padding: theme.space.medium,
      backgroundColor: theme.color.surface,
      borderRadius: theme.radius.card,
    },
    loading: { alignItems: 'center', flexDirection: 'row', gap: theme.space.small },
    item: { gap: 3, paddingVertical: theme.space.small },
    itemName: { color: theme.color.text, fontSize: 17, fontWeight: '600' },
    itemId: { color: theme.color.muted, fontSize: 12 },
    error: { color: theme.color.error },
    muted: { color: theme.color.muted, lineHeight: 21 },
    settings: {
      gap: theme.space.small,
      padding: theme.space.medium,
      borderColor: theme.color.border,
      borderRadius: theme.radius.card,
      borderWidth: 1,
    },
    sectionTitle: { color: theme.color.text, fontSize: 18, fontWeight: '700' },
  });
}
