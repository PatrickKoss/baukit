import type { ReactElement } from 'react';
import { Text, View } from 'react-native';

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
  if (error !== null) return <Text>{error.message}</Text>;
  if (items.length === 0) return <Text>Nothing archived yet.</Text>;
  return (
    <View>
      {items.map((item) => (
        <Text key={item.id}>
          {item.name}, archived on {item.archivedAt.slice(0, 10)}
        </Text>
      ))}
    </View>
  );
}
