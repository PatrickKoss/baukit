import { StoredProfileErasureMarkers } from '@baukit/data-contracts';

import { PRODUCT_NAME } from './product';

/** Survives a crash during an account deletion. Only a mark with a receipt deletes data at the next start. */
export const profileErasureMarker = new StoredProfileErasureMarkers(
  {
    get: (key) => Promise.resolve(localStorage.getItem(key)),
    set: (key, value) => {
      localStorage.setItem(key, value);
      return Promise.resolve();
    },
    delete: (key) => {
      localStorage.removeItem(key);
      return Promise.resolve();
    },
  },
  (subject) => `${PRODUCT_NAME}.profile-erasure-marker.v1\u001f${subject}`,
);
