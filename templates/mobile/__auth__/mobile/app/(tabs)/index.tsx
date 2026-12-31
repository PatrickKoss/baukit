import { type ReactElement, useCallback, useEffect, useRef } from 'react';
import { ActivityIndicator, Platform, ScrollView, StyleSheet, Text, View } from 'react-native';
import { useRouteHeadingFocus } from '@baukit/a11y-core';
import { isAccountChangedError } from '@baukit/api-runtime';
import { useAsyncData } from '@baukit/async/react';
import {
  isPersistenceIdentityMismatchError,
  recheckServerSubjectBeforeSyncAdoption,
} from '@baukit/data-contracts';
import { CodedError, hasErrorCode } from '@baukit/type-guards';
import { useFocusEffect } from 'expo-router';
import { useTranslation } from 'react-i18next';

import { ActionButton } from '../../src/action-button';
import { loadAnalytics } from '../../src/analytics';
import { useAnalyticsConsent } from '../../src/app-shell';
import { apiSessionSubject, useApiSessionSubject } from '../../src/api-session';
import { currentUser, listItems } from '../../src/api';
import type { CurrentUser, Item } from '../../src/api';
import { useAuth } from '../../src/auth';
import { useAuthenticatedLocalData } from '../../src/local-data';
import { productScreenStyles } from '../../src/screen-styles';
import { useSpokenHint } from '../../src/spoken-hint';
import { useTheme, type AppTheme } from '../../src/theme';
import { AnalyticsChoice } from '../../src/settings/analytics-choice';
import { PRODUCT_NAME } from '../../src/product';

const routeHeadingFocusProps = Platform.OS === 'web' ? { tabIndex: -1 } : {};

type Styles = ReturnType<typeof createStyles>;
type LocalData = ReturnType<typeof useAuthenticatedLocalData>;
type Partition = Extract<LocalData['state'], { status: 'ready' }>['partition'];

interface AuthenticatedItems {
  readonly items: readonly Item[];
  readonly user: CurrentUser | undefined;
  readonly error: string | undefined;
  readonly loading: boolean;
}

interface AuthenticatedData {
  readonly items: readonly Item[];
  readonly user: CurrentUser;
}

const NO_ITEMS: readonly Item[] = [];

function loadFailure(cause: unknown) {
  if (isAccountChangedError(cause)) return 'accountChanged';
  if (isPersistenceIdentityMismatchError(cause)) return 'localDataMismatch';
  return hasErrorCode(cause, 'local_data_not_closed') ? 'localDataNotClosed' : 'dataFailed';
}

async function loadAuthenticatedData(
  partition: Partition,
  signal: AbortSignal,
): Promise<AuthenticatedData | undefined> {
  const [items, user] = await Promise.all([listItems(), currentUser()]);
  if (apiSessionSubject() === undefined) return undefined;
  await recheckServerSubjectBeforeSyncAdoption({
    partitionSubject: partition.subject,
    tokenSubject: apiSessionSubject,
    readServerSubject: () => Promise.resolve(user.id),
    adopt: async () => {
      const client = await loadAnalytics();
      if (!signal.aborted) client.identify(user.id);
    },
  });
  return { items, user };
}

function useAuthenticatedItems(
  partition: Partition | undefined,
  blockIdentityMismatch: LocalData['blockIdentityMismatch'],
): AuthenticatedItems {
  const load = useCallback(
    async (signal: AbortSignal): Promise<AuthenticatedData | undefined> => {
      if (partition === undefined) return undefined;
      try {
        return await loadAuthenticatedData(partition, signal);
      } catch (cause) {
        if (isPersistenceIdentityMismatchError(cause)) {
          await blockIdentityMismatch(partition.subject, cause).catch((closeCause: unknown) => {
            throw new CodedError('local_data_not_closed', { cause: closeCause });
          });
        }
        throw cause;
      }
    },
    [blockIdentityMismatch, partition],
  );
  const { t } = useTranslation('status');
  const isConfirmed = useApiSessionSubject() === partition?.subject;
  const { state, latest } = useAsyncData(
    partition === undefined || !isConfirmed ? undefined : load,
  );

  return {
    items: latest?.items ?? NO_ITEMS,
    user: latest?.user,
    error: state.status === 'failed' ? t(loadFailure(state.error)) : undefined,
    loading: state.status === 'running',
  };
}

function LocalDataBlocked({
  localData: { state, retry },
  styles,
}: {
  readonly localData: LocalData;
  readonly styles: Styles;
}): ReactElement | null {
  const { t } = useTranslation('status');
  if (state.status !== 'blocked') return null;
  const canRetry =
    state.reason === 'initialization-failed' || state.reason === 'unfinished-erasure-failed';
  return (
    <>
      <Text accessibilityLiveRegion="assertive" style={styles.error}>
        {t(canRetry ? 'localDataNotOpened' : 'localDataBlocked')}
      </Text>
      {canRetry ? <ActionButton label={t('retry')} onPress={retry} secondary /> : null}
    </>
  );
}

function IdentityCard({
  localData,
  user,
  styles,
}: {
  readonly localData: LocalData;
  readonly user: CurrentUser | undefined;
  readonly styles: Styles;
}): ReactElement {
  const auth = useAuth();
  const { t } = useTranslation(['home', 'settings']);
  const loading = t('identityLoading');
  return (
    <View style={styles.card}>
      <Text style={styles.sectionTitle}>{t('identityTitle')}</Text>
      {auth.error === undefined ? null : (
        <Text style={styles.error}>{t(auth.error.text, { ns: 'settings' })}</Text>
      )}
      <LocalDataBlocked localData={localData} styles={styles} />
      {auth.announcement === undefined ? null : (
        <Text accessibilityLiveRegion="polite" style={styles.muted}>
          {t(auth.announcement.text, { ns: 'settings' })}
        </Text>
      )}
      <Text style={styles.muted}>
        {t('identity', {
          subject: auth.subject,
          backendSubject: user?.subject ?? loading,
          userId: user?.id ?? loading,
        })}
      </Text>
      <Text style={styles.muted}>{t(`localData.${localData.state.status}`)}</Text>
    </View>
  );
}

function ItemsCard({
  data,
  localStatus,
  styles,
  accent,
}: {
  readonly data: AuthenticatedItems;
  readonly localStatus: LocalData['state']['status'];
  readonly styles: Styles;
  readonly accent: string;
}): ReactElement {
  const { t } = useTranslation(['bootstrap', 'home']);
  const hint = t('localDataOpeningHint', { ns: 'home' });
  const { described, hintText } = useSpokenHint(hint);
  const { items, user, error, loading } = data;
  const empty = localStatus === 'ready' && user !== undefined && items.length === 0;
  return (
    <View style={styles.card}>
      <Text style={styles.sectionTitle}>{t('itemsTitle', { ns: 'home' })}</Text>
      {loading || localStatus === 'initializing' ? (
        <View style={styles.loading}>
          <ActivityIndicator
            {...described}
            accessibilityHint={hint}
            accessibilityLabel={t('localDataOpening', { ns: 'home' })}
            color={accent}
          />
          {hintText}
          <Text style={styles.muted}>{t('loadingItems', { ns: 'bootstrap' })}</Text>
        </View>
      ) : null}
      {error === undefined ? null : <Text style={styles.error}>{error}</Text>}
      {empty ? <Text style={styles.muted}>{t('emptyItems', { ns: 'home' })}</Text> : null}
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
  const { t } = useTranslation('home');
  const headingRef = useRef<Text>(null);
  const auth = useAuth();
  const localData = useAuthenticatedLocalData();
  const partition =
    localData.state.status === 'ready' && auth.accessToken !== undefined && !auth.sessionExpired
      ? localData.state.partition
      : undefined;
  const data = useAuthenticatedItems(partition, localData.blockIdentityMismatch);
  const { analytics, consent, loading } = useAnalyticsConsent();
  const viewedCount = data.user === undefined ? undefined : data.items.length;

  useEffect(() => {
    if (consent !== 'granted' || viewedCount === undefined) return;
    analytics?.capture({ name: 'items_viewed', properties: { count: viewedCount } });
  }, [analytics, consent, viewedCount]);

  useFocusEffect(useRouteHeadingFocus(headingRef));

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
        <Text style={styles.subtitle}>{t('subtitle')}</Text>

        <IdentityCard localData={localData} user={data.user} styles={styles} />
        <ItemsCard
          data={data}
          localStatus={localData.state.status}
          styles={styles}
          accent={theme.color.accentControl}
        />

        {consent === 'unknown' && loading !== true ? (
          <View style={styles.settings}>
            <AnalyticsChoice />
          </View>
        ) : null}
      </ScrollView>
    </View>
  );
}

function createStyles(theme: AppTheme) {
  return {
    ...productScreenStyles(theme),
    ...StyleSheet.create({
      loading: { alignItems: 'center', flexDirection: 'row', gap: theme.space.small },
      item: { gap: 3, paddingVertical: theme.space.small },
      itemName: { ...theme.font.semibold, color: theme.color.text, fontSize: 17 },
      itemId: { ...theme.font.regular, color: theme.color.muted, fontSize: 12 },
      settings: {
        gap: theme.space.small,
        padding: theme.space.medium,
        borderColor: theme.color.border,
        borderRadius: theme.radius.card,
        borderWidth: 1,
      },
    }),
  };
}
