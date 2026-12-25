import { germanCatalog } from './de';
import { englishCatalog } from './en';
import { useLanguage } from './language';

const CATALOGS = { en: englishCatalog, de: germanCatalog } as const;

/** The texts of the pages. Renders the caller again when the person picks another language. */
export function useCatalog(): (typeof CATALOGS)[keyof typeof CATALOGS] {
  return CATALOGS[useLanguage()];
}
