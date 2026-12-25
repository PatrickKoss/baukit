import { ignoreFailure } from '@baukit/async';

import type { ShareOutcome } from './export.js';

const EXPORT_FOLDER = 'shared-files';
/** Where `expo-image-picker`, `expo-document-picker` and `expo-print` leave their copies. */
const PICKER_FOLDERS = ['ImagePicker', 'DocumentPicker', 'Print'];
const NEXT_REMOVAL = 'the next start or sign-out removes the copy';

export interface FolderEntry {
  readonly uri: string;
  readonly name: string;
}

/** The files of the app. Every URI is a `file://` URI. */
export interface SharedFileSystem {
  readonly cacheFolder: string;
  /** Where iOS puts a file that another app opened in this one. */
  readonly inboxFolder: string;
  /** The URI of `names` below `folder`. */
  join(folder: string, ...names: readonly string[]): string;
  /** The entries of a folder, none when it does not exist. */
  list(folder: string): readonly FolderEntry[];
  /** Writes a file and creates the folders above it. */
  write(uri: string, contents: string | Uint8Array): void;
  /** Deletes a file or a folder with its contents. Succeeds when it does not exist. */
  remove(uri: string): void;
}

export interface ShareSheet<TOptions> {
  /** True when the receiving app can read the file after `open` resolved, as on Android. */
  readonly readsFileLater: boolean;
  isAvailable(): Promise<boolean>;
  open(uri: string, options?: TOptions): Promise<void>;
}

export interface SharedFilesOptions<TOptions> {
  readonly files: SharedFileSystem;
  readonly sheet: ShareSheet<TOptions>;
  /** Names the exports that older versions of the app wrote straight into the cache folder. */
  readonly isOldExport?: (name: string) => boolean;
}

export interface SharedFile {
  /** The name the receiving app shows. It must be a single path segment. */
  readonly name: string;
  readonly contents: string | Uint8Array;
}

/** The copies of files that a phone app makes when it shares or picks one. */
export interface SharedFiles<TOptions> {
  /**
   * Writes the file into a folder of its own and opens the share sheet. The copy stays after the call
   * when the receiving app can still read it.
   */
  share(
    file: SharedFile,
    options?: TOptions,
  ): Promise<Extract<ShareOutcome, 'shared' | 'unavailable'>>;
  /**
   * Runs `read` and then deletes the picked copy, also when `read` fails. A URI outside the app's own
   * cache and inbox is the person's file and stays.
   */
  readPicked<T>(uri: string, read: () => Promise<T>): Promise<T>;
  /**
   * Deletes what earlier runs of the app left. Call it at the start, before the person can pick a file.
   * Later calls only retry what could not be deleted.
   */
  removeLeftovers(): Promise<void>;
  /** Deletes the copies when `account` differs from the last one. Call it before the account opens. */
  openAccount(account: string): Promise<void>;
  /** Deletes every copy. Call it on the sign-out itself, not whenever no account is known. */
  removeAll(): Promise<void>;
  /** Deletes the copies of an account whose data is erased, and keeps those of another open account. */
  eraseAccount(account: string): Promise<void>;
}

function pathSegments(uri: string): readonly string[] | undefined {
  const encoded = /^file:\/\/(\/[^?#]*)$/u.exec(uri)?.[1];
  if (encoded === undefined) return undefined;
  let path: string;
  try {
    path = decodeURIComponent(encoded);
  } catch {
    return undefined;
  }
  const segments = path.split('/').filter((segment) => segment !== '');
  if (segments.some((segment) => segment === '.' || segment === '..')) return undefined;
  const isPrivateAlias = segments[0] === 'private' && segments[1] === 'var';
  return isPrivateAlias ? segments.slice(1) : segments;
}

function isBelow(uri: string, folder: string): boolean {
  const path = pathSegments(uri);
  const parent = pathSegments(folder);
  return (
    path !== undefined &&
    parent !== undefined &&
    path.length > parent.length &&
    parent.every((segment, index) => segment === path[index])
  );
}

function requireFileName(name: string): void {
  if (name === '' || name === '.' || name === '..' || /[/\\]/u.test(name)) {
    throw new RangeError('The name of a shared file must be a single path segment.');
  }
}

/** Runs `work` at once and turns what it throws into a rejection. */
function settle(work: () => void): Promise<void> {
  return new Promise((resolve) => {
    work();
    resolve();
  });
}

/** Tries every URI, then throws when one of them is still there. */
function removeEach(
  files: SharedFileSystem,
  uris: Iterable<string>,
  removed: (uri: string) => void,
): void {
  const failures: unknown[] = [];
  for (const uri of uris) {
    try {
      files.remove(uri);
      removed(uri);
    } catch (error) {
      failures.push(error);
    }
  }
  if (failures.length > 0) {
    throw new Error(`Could not delete ${String(failures.length)} copies of files.`, {
      cause: failures[0],
    });
  }
}

/** Finds and deletes the copies of one run of the app. */
function createCopies(
  files: SharedFileSystem,
  isOldExport: (name: string) => boolean,
): {
  readonly picked: Set<string>;
  newExportFolder(): string;
  removeLeftovers(): void;
  removeAll(): void;
} {
  const exportFolder = files.join(files.cacheFolder, EXPORT_FOLDER);
  const runPrefix = `${Date.now().toString(36)}-`;
  const picked = new Set<string>();
  let exportCount = 0;
  let leftovers: Set<string> | undefined;

  function find(exports: readonly FolderEntry[]): string[] {
    const pickerCopies = PICKER_FOLDERS.flatMap((name) =>
      files.list(files.join(files.cacheFolder, name)),
    );
    const oldExports = files.list(files.cacheFolder).filter(({ name }) => isOldExport(name));
    return [...exports, ...pickerCopies, ...oldExports].map(({ uri }) => uri);
  }

  return {
    picked,
    newExportFolder() {
      exportCount += 1;
      return files.join(exportFolder, `${runPrefix}${String(exportCount)}`);
    },
    removeLeftovers() {
      const found = (leftovers ??= new Set(
        find(files.list(exportFolder).filter(({ name }) => !name.startsWith(runPrefix))),
      ));
      removeEach(files, [...found], (uri) => found.delete(uri));
    },
    removeAll() {
      const inbox = files.list(files.inboxFolder).map(({ uri }) => uri);
      const copies = [...find(files.list(exportFolder)), ...inbox, ...picked];
      removeEach(files, new Set(copies), (uri) => picked.delete(uri));
    },
  };
}

export function createSharedFiles<TOptions>({
  files,
  sheet,
  isOldExport = () => false,
}: SharedFilesOptions<TOptions>): SharedFiles<TOptions> {
  const copies = createCopies(files, isOldExport);
  let lastAccount: string | undefined;
  let signedOut = false;

  function discard(uri: string): Promise<void> {
    return ignoreFailure(
      settle(() => {
        files.remove(uri);
        copies.picked.delete(uri);
      }),
      NEXT_REMOVAL,
    );
  }

  return {
    async share(file, options) {
      requireFileName(file.name);
      const folder = copies.newExportFolder();
      const uri = files.join(folder, file.name);
      let isReceived = false;
      try {
        files.write(uri, file.contents);
        if (!(await sheet.isAvailable())) return 'unavailable';
        await sheet.open(uri, options);
        isReceived = true;
        return 'shared';
      } finally {
        if (!isReceived || !sheet.readsFileLater) await discard(folder);
      }
    },
    async readPicked(uri, read) {
      const isCopy = isBelow(uri, files.cacheFolder) || isBelow(uri, files.inboxFolder);
      if (isCopy) copies.picked.add(uri);
      try {
        return await read();
      } finally {
        if (isCopy) await discard(uri);
      }
    },
    removeLeftovers: () =>
      settle(() => {
        copies.removeLeftovers();
      }),
    openAccount: (account) =>
      settle(() => {
        const isOther = signedOut || (lastAccount !== undefined && lastAccount !== account);
        if (isOther) copies.removeAll();
        else copies.removeLeftovers();
        signedOut = false;
        lastAccount = account;
      }),
    removeAll: () =>
      settle(() => {
        signedOut = true;
        lastAccount = undefined;
        copies.removeAll();
      }),
    eraseAccount: (account) =>
      settle(() => {
        if (lastAccount === undefined || lastAccount === account) copies.removeAll();
        else copies.removeLeftovers();
      }),
  };
}
