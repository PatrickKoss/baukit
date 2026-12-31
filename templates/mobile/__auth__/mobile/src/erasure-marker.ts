import * as Crypto from 'expo-crypto';
import { StoredProfileErasureMarkers } from '@baukit/data-contracts';

import { deviceStorage } from './device-storage';
import { PRODUCT_NAME } from './product';

async function markerKey(subject: string): Promise<string> {
  const digest = await Crypto.digestStringAsync(Crypto.CryptoDigestAlgorithm.SHA256, subject);
  return `${PRODUCT_NAME}.profile-erasure-marker.v1.${digest}`;
}

/** Survives a crash during an account deletion. Only a mark with a receipt deletes data at the next start. */
export const profileErasureMarker = new StoredProfileErasureMarkers(deviceStorage, markerKey);
