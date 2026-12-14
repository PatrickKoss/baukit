export const SETTINGS_PAGE = 'settings';
export const SETTINGS_HREF = `/?page=${SETTINGS_PAGE}` as const;

export function isSettingsAddress(address: string): boolean {
  return address.split('#', 1)[0] === SETTINGS_HREF;
}
