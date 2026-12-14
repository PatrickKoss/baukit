import { isRecord } from '@baukit/type-guards';

export const LEGAL_PAGES = ['imprint', 'privacyPolicy', 'terms', 'accessibility'] as const;
export type LegalPage = (typeof LEGAL_PAGES)[number];

export interface LegalLink {
  readonly page: LegalPage;
  readonly url: `https://${string}`;
}

function isSecureUrl(value: unknown): value is `https://${string}` {
  return typeof value === 'string' && /^https:\/\/\S+$/u.test(value);
}

/** The legal pages that `app.config.ts` got an address for. A page without one is not shown. */
export function parseLegalLinks(configured: unknown): readonly LegalLink[] {
  if (!isRecord(configured)) return [];
  return LEGAL_PAGES.flatMap((page) => {
    const url = configured[page];
    return isSecureUrl(url) ? [{ page, url }] : [];
  });
}
