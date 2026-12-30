import { beforeEach, describe, expect, it, vi } from 'vitest';

import { createExpoSharedFiles } from './shared-files-expo.js';

const CACHE = 'file:///app/cache';
const INBOX = 'file:///app/documents/Inbox';

const device = vi.hoisted(() => ({
  os: 'android',
  /** The contents of each file, and `null` for a folder. */
  entries: new Map<string, string | Uint8Array | null>(),
  shared: [] as unknown[],
}));

vi.mock('react-native', () => ({
  Platform: {
    get OS() {
      return device.os;
    },
  },
}));

vi.mock('expo-sharing', () => ({
  isAvailableAsync: () => Promise.resolve(true),
  shareAsync: (uri: string) => {
    device.shared.push(device.entries.get(uri));
    return Promise.resolve();
  },
}));

vi.mock('expo-file-system', () => {
  const parentOf = (uri: string) => uri.slice(0, uri.lastIndexOf('/'));
  class Entry {
    public readonly uri: string;
    public constructor(uri: string) {
      this.uri = uri;
    }
    public get exists(): boolean {
      return device.entries.has(this.uri);
    }
    public get name(): string {
      return decodeURIComponent(this.uri.slice(this.uri.lastIndexOf('/') + 1));
    }
    public delete(): void {
      const isFolder = device.entries.get(this.uri) === null;
      if (!this.exists || isFolder !== this instanceof Directory) throw new Error('cannot delete');
      for (const uri of [...device.entries.keys()]) {
        if (uri === this.uri || uri.startsWith(`${this.uri}/`)) device.entries.delete(uri);
      }
    }
  }
  class Directory extends Entry {
    public create(options: { intermediates: boolean; idempotent: boolean }): void {
      if (this.exists && !options.idempotent) throw new Error('the folder exists');
      const parent = new Directory(parentOf(this.uri));
      if (!parent.exists && options.intermediates) parent.create(options);
      if (!parent.exists) throw new Error('no parent folder');
      device.entries.set(this.uri, null);
    }
    public list(): Entry[] {
      if (!this.exists) throw new Error('no such folder');
      return [...device.entries]
        .filter(([uri]) => parentOf(uri) === this.uri)
        .map(([uri, contents]) => (contents === null ? new Directory(uri) : new File(uri)));
    }
  }
  class File extends Entry {
    public get parentDirectory(): Directory {
      return new Directory(parentOf(this.uri));
    }
    public write(contents: string | Uint8Array): void {
      if (!this.parentDirectory.exists) throw new Error('no parent folder');
      device.entries.set(this.uri, contents);
    }
  }
  const Paths = {
    cache: new Directory('file:///app/cache'),
    document: new Directory('file:///app/documents'),
    join: (first: string | Entry, ...names: string[]) =>
      [typeof first === 'string' ? first : first.uri, ...names.map(encodeURIComponent)].join('/'),
    info: (uri: string) => {
      const contents = device.entries.get(uri);
      return {
        exists: contents !== undefined,
        isDirectory: contents === undefined ? null : contents === null,
      };
    },
  };
  return { Directory, File, Paths };
});

beforeEach(() => {
  device.os = 'android';
  device.entries = new Map([[CACHE, null]]);
  device.shared = [];
});

function files(): string[] {
  return [...device.entries].filter(([, contents]) => contents !== null).map(([uri]) => uri);
}

describe('createExpoSharedFiles', () => {
  it('keeps the export on Android until the sign-out', async () => {
    const shared = createExpoSharedFiles();
    await expect(shared.share({ name: 'my items.csv', contents: 'milk' })).resolves.toBe('shared');
    expect(device.shared).toEqual(['milk']);
    expect(files()).toEqual([expect.stringMatching(/^file:\/\/\/app\/cache\/.*my%20items\.csv$/u)]);
    await shared.removeAll();
    expect(files()).toEqual([]);
  });

  it('keeps no export on iOS', async () => {
    device.os = 'ios';
    await createExpoSharedFiles().share({ name: 'items.csv', contents: 'milk' });
    expect(device.shared).toEqual(['milk']);
    expect(files()).toEqual([]);
  });

  it('deletes picked files and folders that an earlier run left', async () => {
    device.entries.set(`${CACHE}/DocumentPicker`, null);
    device.entries.set(`${CACHE}/DocumentPicker/id`, null);
    for (const name of ['DocumentPicker/id/a.json', 'DocumentPicker/b.json', 'old.csv', 'c.csv']) {
      device.entries.set(`${CACHE}/${name}`, '');
    }
    await createExpoSharedFiles({ isOldExport: (name) => name === 'old.csv' }).removeLeftovers();
    expect(files()).toEqual([`${CACHE}/c.csv`]);
  });

  it('deletes the copy of a file that another app opened in this one', async () => {
    device.entries.set(INBOX, null);
    device.entries.set(`${INBOX}/a.json`, '{}');
    await createExpoSharedFiles().readPicked(`${INBOX}/a.json`, () => Promise.resolve());
    expect(files()).toEqual([]);
  });
});
