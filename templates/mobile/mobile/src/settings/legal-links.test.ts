import { parseLegalLinks } from './legal-links';

it('keeps the order of the pages and leaves out a page without an https address', () => {
  expect(
    parseLegalLinks({
      privacyPolicy: 'https://example.test/privacy',
      imprint: 'https://example.test/imprint',
      terms: '',
      accessibility: 'http://example.test/accessibility',
    }),
  ).toEqual([
    { page: 'imprint', url: 'https://example.test/imprint' },
    { page: 'privacyPolicy', url: 'https://example.test/privacy' },
  ]);
  expect(parseLegalLinks(undefined)).toEqual([]);
});
