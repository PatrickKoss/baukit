{% if context.pwa and not context.web %}/** The browser build of `device-storage.ts`. Expo SecureStore has no browser implementation. */
export const deviceStorage: (typeof import('./device-storage'))['deviceStorage'] = {
  get: async (key) => Promise.resolve(localStorage.getItem(key)),
  set: async (key, value) => {
    localStorage.setItem(key, value);
    return Promise.resolve();
  },
  delete: async (key) => {
    localStorage.removeItem(key);
    return Promise.resolve();
  },
};
{% endif %}