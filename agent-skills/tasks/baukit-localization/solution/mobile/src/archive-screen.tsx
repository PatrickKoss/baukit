import type { ReactElement } from 'react';
import { Text, View } from 'react-native';

import { i18n } from './localization/i18n';

export interface ArchivedItem {
  readonly id: string;
  readonly name: string;
  readonly archivedAt: string;
}

export function ArchiveScreen({
  items,
  error,
}: {
  readonly items: readonly ArchivedItem[];
  readonly error: Error | null;
}): ReactElement {
  if (error !== null) return <Text>{i18n.t('home:archive.failed')}</Text>;
  if (items.length === 0) return <Text>{i18n.t('home:archive.empty')}</Text>;
  const day = new Intl.DateTimeFormat(i18n.language, { dateStyle: 'medium' });
  return (
    <View>
      {items.map((item) => (
        <Text key={item.id}>
          {i18n.t('home:archive.row', {
            name: item.name,
            date: day.format(new Date(item.archivedAt)),
          })}
        </Text>
      ))}
    </View>
  );
}
