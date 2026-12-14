import type { RuntimeConfig } from '../runtime-config';

export type LegalPage = 'imprint' | 'privacyPolicy' | 'terms' | 'accessibility';

export interface LegalLink {
  readonly page: LegalPage;
  readonly url: string;
}

/** The legal pages that the runtime config has an address for. A page without one is not shown. */
export function legalLinks(config: RuntimeConfig): readonly LegalLink[] {
  const pages: readonly (readonly [LegalPage, string | undefined])[] = [
    ['imprint', config.imprintUrl],
    ['privacyPolicy', config.privacyPolicyUrl],
    ['terms', config.termsUrl],
    ['accessibility', config.accessibilityUrl],
  ];
  return pages.flatMap(([page, url]) => (url === undefined ? [] : [{ page, url }]));
}
