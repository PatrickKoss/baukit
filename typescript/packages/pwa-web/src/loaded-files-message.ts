import { isRecord, isStringArray } from '@baukit/type-guards';

const MESSAGE_TYPE = 'baukit:loaded-files';
export const MAX_ADDRESSES_PER_MESSAGE = 250;
export const MAX_ADDRESS_LENGTH = 2_048;

export interface LoadedFilesMessage {
  readonly type: typeof MESSAGE_TYPE;
  readonly addresses: readonly string[];
}

export function loadedFilesMessage(addresses: readonly string[]): LoadedFilesMessage {
  return { type: MESSAGE_TYPE, addresses };
}

/** The addresses in a message of `reportLoadedFiles`, or `undefined` for every other message. */
export function readLoadedFiles(data: unknown): readonly string[] | undefined {
  if (!isRecord(data) || data['type'] !== MESSAGE_TYPE) {
    return undefined;
  }
  const { addresses } = data;
  if (!Array.isArray(addresses) || addresses.length > MAX_ADDRESSES_PER_MESSAGE) {
    return undefined;
  }
  if (!isStringArray(addresses)) {
    return undefined;
  }
  return addresses.some(({ length }) => length > MAX_ADDRESS_LENGTH) ? undefined : addresses;
}
