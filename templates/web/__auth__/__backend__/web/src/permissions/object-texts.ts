import { chosenCounts, type AgentGrant, type ApiToken } from '@baukit/api-runtime/permissions';

import { fillText } from '../fill-text';
import { useLanguage, type Language } from '../localization/language';
import { objectCopy, type ObjectCopy } from './object-copy';

export type TypeCopy = ObjectCopy['types']['item'];

export function useObjectCopy(): ObjectCopy {
  return objectCopy[useLanguage()];
}

/** The texts of one type of object. A type without own texts gets the ones of `other`. */
export function typeCopy({ types }: ObjectCopy, type: string): TypeCopy {
  return Object.entries(types).find(([name]) => name === type)?.[1] ?? types.other;
}

export function countText({ count: texts }: TypeCopy, count: number): string {
  return fillText(count === 1 ? texts.one : texts.other, { count: String(count) });
}

/** How many objects a token or grant is limited to. Empty when it reaches all. */
export function chosenLines(
  language: Language,
  credential: ApiToken | AgentGrant,
): readonly string[] {
  return chosenCounts(credential).map(({ type, count }) =>
    countText(typeCopy(objectCopy[language], type), count),
  );
}
