import { chosenCounts, type AgentGrant, type ApiToken } from '@baukit/api-runtime/permissions';

import { englishObjects } from './object-copy';
import { useTexts, type Texts } from './texts';

type TypeText = Exclude<keyof typeof englishObjects.types.item, 'count'>;

export interface ObjectTexts {
  /** A text of `object-copy.ts`. */
  readonly t: Texts['t'];
  /** A text of one type of object. A type without own texts gets the ones of `other`. */
  readonly ofType: (type: string, text: TypeText) => string;
  readonly count: (type: string, count: number) => string;
  /** How many objects a token or grant is limited to. Empty when it reaches all. */
  readonly chosen: (credential: ApiToken | AgentGrant) => readonly string[];
}

const textsOf = (type: string): string =>
  Object.hasOwn(englishObjects.types, type) ? type : 'other';

export function useObjectTexts(): ObjectTexts {
  const { t: translate } = useTexts();
  const t: Texts['t'] = (key, values) => translate(`objects.${key}`, values);
  const count: ObjectTexts['count'] = (type, number) =>
    t(`types.${textsOf(type)}.count.${number === 1 ? 'one' : 'other'}`, { number });
  return {
    t,
    count,
    ofType: (type, text) => t(`types.${textsOf(type)}.${text}`),
    chosen: (credential) =>
      chosenCounts(credential).map(({ type, count: number }) => count(type, number)),
  };
}
