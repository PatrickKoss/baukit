import { describe, expect, it, vi } from 'vitest';

import { createSharedFiles, type SharedFileSystem, type ShareSheet } from './shared-files.js';

const CACHE = 'file:///data/user/0/app/cache/';
const INBOX = 'file:///data/user/0/app/files/Inbox';
const PICKED = `${CACHE}DocumentPicker/picked.json`;

class MemoryFiles implements SharedFileSystem {
  public readonly cacheFolder: string = CACHE;
  public readonly inboxFolder: string = INBOX;
  public readonly locked = new Set<string>();
  private readonly contents = new Map<string, string | Uint8Array>();

  public constructor(...uris: readonly string[]) {
    for (const uri of uris) this.write(uri, uri);
  }

  public uris(): string[] {
    return [...this.contents.keys()].sort();
  }

  public join(folder: string, ...names: readonly string[]): string {
    return [folder.replace(/\/$/u, ''), ...names].join('/');
  }

  public list(folder: string): { uri: string; name: string }[] {
    const prefix = this.join(folder, '');
    const names = this.uris()
      .filter((uri) => uri.startsWith(prefix))
      .map((uri) => uri.slice(prefix.length).split('/')[0] ?? '');
    return [...new Set(names)].map((name) => ({ name, uri: `${prefix}${name}` }));
  }

  public write(uri: string, contents: string | Uint8Array): void {
    this.contents.set(uri, contents);
  }

  public remove(uri: string): void {
    if (this.locked.has(uri)) throw new Error('busy');
    for (const file of this.uris()) {
      if (file === uri || file.startsWith(`${uri}/`)) this.contents.delete(file);
    }
  }
}

function phone(
  files: SharedFileSystem,
  sheet: Partial<ShareSheet<{ title: string }>> = {},
): ReturnType<typeof createSharedFiles<{ title: string }>> {
  return createSharedFiles({
    files,
    sheet: {
      readsFileLater: true,
      isAvailable: () => Promise.resolve(true),
      open: () => Promise.resolve(),
      ...sheet,
    },
    isOldExport: (name) => name.startsWith('app-export-'),
  });
}

const csv = { name: 'items.csv', contents: 'milk' };

describe('share', () => {
  it('opens the sheet with a file that keeps its name in a folder of its own', async () => {
    const files = new MemoryFiles();
    const open = vi.fn<ShareSheet<{ title: string }>['open']>().mockResolvedValue();
    const shared = phone(files, { open });

    await expect(shared.share(csv, { title: 'Items' })).resolves.toBe('shared');
    await shared.share(csv);

    const uris = files.uris();
    expect(uris).toHaveLength(2);
    expect(open.mock.calls).toEqual([
      [uris[0], { title: 'Items' }],
      [uris[1], undefined],
    ]);
    for (const uri of uris) expect(uri).toMatch(/\/shared-files\/[^/]+\/items\.csv$/u);
  });

  it('keeps no copy when the receiving app has read the file before the sheet closes', async () => {
    const files = new MemoryFiles();
    await phone(files, { readsFileLater: false }).share(csv);
    expect(files.uris()).toEqual([]);
  });

  it('keeps no copy when the phone has no share sheet', async () => {
    const files = new MemoryFiles();
    const shared = phone(files, { isAvailable: () => Promise.resolve(false) });
    await expect(shared.share(csv)).resolves.toBe('unavailable');
    expect(files.uris()).toEqual([]);
  });

  it('keeps no copy when the sheet does not open', async () => {
    const files = new MemoryFiles();
    const shared = phone(files, { open: () => Promise.reject(new Error('no activity')) });
    await expect(shared.share(csv)).rejects.toThrow('no activity');
    expect(files.uris()).toEqual([]);
  });

  it.each(['', '.', '..', '../items.csv', 'a\\b'])('refuses the file name %j', async (name) => {
    const files = new MemoryFiles();
    await expect(phone(files).share({ ...csv, name })).rejects.toThrow(RangeError);
    expect(files.uris()).toEqual([]);
  });

  it('writes nothing after a sign-out that arrives while the sheet is still opening', async () => {
    const files = new MemoryFiles();
    const shared = phone(files);
    const sharing = shared.share(csv);
    await shared.removeAll();
    await sharing;
    expect(files.uris()).toEqual([]);
  });
});

describe('readPicked', () => {
  it('deletes the copy after it was read', async () => {
    const files = new MemoryFiles(PICKED);
    const read = phone(files).readPicked(PICKED, () => Promise.resolve(files.uris()));
    await expect(read).resolves.toEqual([PICKED]);
    expect(files.uris()).toEqual([]);
  });

  it('deletes the copy when reading fails', async () => {
    const files = new MemoryFiles(PICKED);
    const read = phone(files).readPicked(PICKED, () => Promise.reject(new Error('no JSON')));
    await expect(read).rejects.toThrow('no JSON');
    expect(files.uris()).toEqual([]);
  });

  it.each([
    [`${INBOX}/opened%20here.json`, []],
    ['content://com.android.providers/document/1', ['content://com.android.providers/document/1']],
    ['file:///storage/emulated/0/Download/a.json', ['file:///storage/emulated/0/Download/a.json']],
    ['file:///data/user/0/app/cache-2/a.json', ['file:///data/user/0/app/cache-2/a.json']],
    [`${CACHE}../files/app.db`, [`${CACHE}../files/app.db`]],
    [`${CACHE}%2E%2E/files/app.db`, [`${CACHE}%2E%2E/files/app.db`]],
    [`${CACHE}..%2Ffiles/app.db`, [`${CACHE}..%2Ffiles/app.db`]],
    [`${CACHE}broken%`, [`${CACHE}broken%`]],
  ])('reads %s and leaves %j', async (uri, left) => {
    const files = new MemoryFiles(uri);
    await expect(phone(files).readPicked(uri, () => Promise.resolve('read'))).resolves.toBe('read');
    expect(files.uris()).toEqual(left);
  });

  it('never deletes the cache folder itself', async () => {
    const files = new MemoryFiles(`${CACHE}images/a.png`);
    await phone(files).readPicked(CACHE, () => Promise.resolve());
    expect(files.uris()).toEqual([`${CACHE}images/a.png`]);
  });

  it('knows a copy by both names of the iOS folder', async () => {
    const picked = 'file:///private/var/mobile/app/Library/Caches/DocumentPicker/a.json';
    const files = new MemoryFiles(picked);
    Object.assign(files, { cacheFolder: 'file:///var/mobile/app/Library/Caches/' });
    await phone(files).readPicked(picked, () => Promise.resolve());
    expect(files.uris()).toEqual([]);
  });

  it('leaves a copy that cannot be deleted to the sign-out', async () => {
    const copy = `${CACHE}other-picker/a.json`;
    const files = new MemoryFiles(copy);
    files.locked.add(copy);
    const shared = phone(files);
    await expect(shared.readPicked(copy, () => Promise.resolve('read'))).resolves.toBe('read');
    expect(files.uris()).toEqual([copy]);

    files.locked.clear();
    await shared.removeAll();
    expect(files.uris()).toEqual([]);
  });
});

const LEFTOVERS = [
  `${CACHE}DocumentPicker/a.json`,
  `${CACHE}ImagePicker/b.jpg`,
  `${CACHE}Print/c.pdf`,
  `${CACHE}app-export-2.csv`,
  `${CACHE}shared-files/earlier/d.csv`,
];
const FOREIGN = [`${CACHE}http-cache/e`, `${CACHE}journal.csv`];

describe('removeLeftovers', () => {
  it('deletes the copies of earlier runs and no other file', async () => {
    const opened = `${INBOX}/opened.json`;
    const files = new MemoryFiles(...LEFTOVERS, ...FOREIGN, opened);
    await phone(files).removeLeftovers();
    expect(files.uris()).toEqual([...FOREIGN, opened].sort());
  });

  it('keeps the files of this run', async () => {
    const files = new MemoryFiles(...LEFTOVERS);
    const shared = phone(files);
    await shared.share(csv);
    await shared.removeLeftovers();
    files.write(PICKED, 'picked now');
    await shared.removeLeftovers();
    expect(files.uris()).toEqual([PICKED, expect.stringMatching(/items\.csv$/u)]);
  });

  it('deletes the rest, rejects and tries a file again that could not be deleted', async () => {
    const files = new MemoryFiles(...LEFTOVERS);
    files.locked.add(LEFTOVERS[1] ?? '');
    const shared = phone(files);
    await expect(shared.removeLeftovers()).rejects.toThrow('Could not delete 1 copies');
    expect(files.uris()).toEqual([LEFTOVERS[1]]);

    files.locked.clear();
    await shared.removeLeftovers();
    expect(files.uris()).toEqual([]);
  });
});

describe('accounts', () => {
  it('keeps the export while the same account opens again', async () => {
    const files = new MemoryFiles();
    const shared = phone(files);
    await shared.openAccount('ada');
    await shared.share(csv);
    await shared.openAccount('ada');
    expect(files.uris()).toHaveLength(1);
  });

  it('deletes the copies when another account opens', async () => {
    const files = new MemoryFiles();
    const shared = phone(files);
    await shared.openAccount('ada');
    await shared.share(csv);
    await shared.openAccount('grace');
    expect(files.uris()).toEqual([]);
  });

  it('deletes the copies of another account at its next start after a failed attempt', async () => {
    const files = new MemoryFiles();
    const shared = phone(files);
    await shared.openAccount('ada');
    files.write(PICKED, 'picked');
    files.locked.add(PICKED);
    await expect(shared.openAccount('grace')).rejects.toThrow('Could not delete');

    files.locked.clear();
    await shared.openAccount('grace');
    expect(files.uris()).toEqual([]);
  });

  it('deletes everything on the sign-out, also what was written after it', async () => {
    const files = new MemoryFiles(...LEFTOVERS, ...FOREIGN, `${INBOX}/opened.json`);
    const shared = phone(files);
    await shared.openAccount('ada');
    await shared.share(csv);
    files.write(PICKED, 'picked');
    await shared.removeAll();
    expect(files.uris()).toEqual(FOREIGN);

    await shared.share(csv);
    await shared.openAccount('grace');
    expect(files.uris()).toEqual(FOREIGN);
  });

  it('deletes the copies of the erased account', async () => {
    const files = new MemoryFiles();
    const shared = phone(files);
    await shared.openAccount('ada');
    await shared.share(csv);
    await shared.eraseAccount('ada');
    expect(files.uris()).toEqual([]);
  });

  it('deletes the copies of an earlier run when an erasure finishes after a restart', async () => {
    const files = new MemoryFiles(...LEFTOVERS);
    await phone(files).eraseAccount('ada');
    expect(files.uris()).toEqual([]);
  });

  it('keeps the export of the open account when another one is erased', async () => {
    const files = new MemoryFiles();
    const shared = phone(files);
    await shared.openAccount('grace');
    await shared.share(csv);
    await shared.eraseAccount('ada');
    expect(files.uris()).toHaveLength(1);
  });

  it('rejects an erasure that leaves a copy', async () => {
    const files = new MemoryFiles(PICKED);
    files.locked.add(PICKED);
    await expect(phone(files).eraseAccount('ada')).rejects.toThrow('Could not delete');
  });
});
