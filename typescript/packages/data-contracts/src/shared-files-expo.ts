import { Directory, File, Paths } from 'expo-file-system';
import * as Sharing from 'expo-sharing';
import { Platform } from 'react-native';

import {
  createSharedFiles,
  type SharedFiles,
  type SharedFilesOptions,
  type SharedFileSystem,
  type ShareSheet,
} from './shared-files.js';

export type ExpoSharedFiles = SharedFiles<Sharing.SharingOptions>;

function expoFileSystem(): SharedFileSystem {
  return {
    cacheFolder: Paths.cache.uri,
    inboxFolder: Paths.join(Paths.document, 'Inbox'),
    join: (folder, ...names) => Paths.join(folder, ...names),
    list(folder) {
      const directory = new Directory(folder);
      return directory.exists ? directory.list().map(({ uri, name }) => ({ uri, name })) : [];
    },
    write(uri, contents) {
      const file = new File(uri);
      file.parentDirectory.create({ idempotent: true, intermediates: true });
      file.write(contents);
    },
    remove(uri) {
      const { exists, isDirectory } = Paths.info(uri);
      if (exists) (isDirectory === true ? new Directory(uri) : new File(uri)).delete();
    },
  };
}

function expoShareSheet(): ShareSheet<Sharing.SharingOptions> {
  return {
    readsFileLater: Platform.OS === 'android',
    isAvailable: Sharing.isAvailableAsync,
    open: Sharing.shareAsync,
  };
}

/**
 * {@link createSharedFiles} with `expo-file-system` and `expo-sharing`. It runs on Android and iOS only.
 * Create it once per app, because it remembers which files belong to this run.
 *
 * On Android a receiving app may read the file after the share sheet closed.
 * https://developer.android.com/training/secure-file-sharing/share-file
 */
export function createExpoSharedFiles(
  options: Pick<SharedFilesOptions<Sharing.SharingOptions>, 'isOldExport'> = {},
): ExpoSharedFiles {
  return createSharedFiles({ ...options, files: expoFileSystem(), sheet: expoShareSheet() });
}
