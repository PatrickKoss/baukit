import { catalogLanguage, languageChoice } from '../localization/language';
import { appearance, applyAppearance } from './appearance';

interface SystemMode {
  readonly matches: boolean;
  addEventListener(type: 'change', listener: () => void): void;
}

/** Applies the saved appearance and language before the first paint, and every later change. */
export function followSettings(root: HTMLElement, prefersDark: SystemMode): void {
  const showAppearance = (): void => {
    applyAppearance(root, appearance.get(), prefersDark.matches);
  };
  const showLanguage = (): void => {
    root.lang = catalogLanguage();
  };
  showAppearance();
  showLanguage();
  appearance.subscribe(showAppearance);
  languageChoice.subscribe(showLanguage);
  prefersDark.addEventListener('change', showAppearance);
}
