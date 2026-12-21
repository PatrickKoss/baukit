import { PersistenceIdentityMismatchError } from './identity-error.js';

interface SubtleCryptoLike {
  digest(algorithm: string, data: Uint8Array): Promise<ArrayBuffer>;
}

function webCryptoSubtle(): SubtleCryptoLike {
  const cryptoValue: unknown = Reflect.get(globalThis, 'crypto');
  const subtle: unknown =
    typeof cryptoValue === 'object' && cryptoValue !== null
      ? Reflect.get(cryptoValue, 'subtle')
      : undefined;
  if (
    typeof subtle !== 'object' ||
    subtle === null ||
    typeof Reflect.get(subtle, 'digest') !== 'function'
  ) {
    throw new PersistenceIdentityMismatchError(
      'A Web Crypto SHA-256 implementation is required before local data can be opened.',
    );
  }
  return subtle as SubtleCryptoLike;
}

function utf8(value: string): Uint8Array {
  const bytes: number[] = [];
  for (const character of value) {
    const codePoint = character.codePointAt(0);
    if (codePoint === undefined) continue;
    if (codePoint <= 0x7f) {
      bytes.push(codePoint);
    } else if (codePoint <= 0x7ff) {
      bytes.push(0xc0 | (codePoint >> 6), 0x80 | (codePoint & 0x3f));
    } else if (codePoint <= 0xffff) {
      bytes.push(
        0xe0 | (codePoint >> 12),
        0x80 | ((codePoint >> 6) & 0x3f),
        0x80 | (codePoint & 0x3f),
      );
    } else {
      bytes.push(
        0xf0 | (codePoint >> 18),
        0x80 | ((codePoint >> 12) & 0x3f),
        0x80 | ((codePoint >> 6) & 0x3f),
        0x80 | (codePoint & 0x3f),
      );
    }
  }
  return new Uint8Array(bytes);
}

function hexadecimal(bytes: Uint8Array): string {
  return [...bytes].map((byte) => byte.toString(16).padStart(2, '0')).join('');
}

export async function sha256(value: string): Promise<string> {
  const digest = await webCryptoSubtle().digest('SHA-256', utf8(value));
  return hexadecimal(new Uint8Array(digest));
}

/** Prefixes `value` with its UTF-8 length, so joined parts cannot run into each other. */
export function lengthPrefixed(value: string): string {
  return `${String(utf8(value).byteLength)}:${value}`;
}
