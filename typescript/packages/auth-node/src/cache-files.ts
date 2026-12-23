/// <reference types="node" />

import { lstat, mkdir } from 'node:fs/promises';
import { join, parse, resolve, sep } from 'node:path';

import { AuthNodeError } from './errors.js';

export const PRIVATE_FILE_MODE = 0o600;
export const UNSAFE_MODE_BITS = 0o077;
const PRIVATE_DIRECTORY_MODE = 0o700;

export async function preparePrivateDirectory(
  path: string,
  platform: NodeJS.Platform,
): Promise<void> {
  try {
    await assertNoSymlink(path, false);
    await mkdir(path, { recursive: true, mode: PRIVATE_DIRECTORY_MODE });
    await assertNoSymlink(path, false);
    const metadata = await lstat(path);
    if (!metadata.isDirectory()) throw new AuthNodeError('cache_permission');
    if (platform !== 'win32' && (metadata.mode & UNSAFE_MODE_BITS) !== 0) {
      throw new AuthNodeError('cache_permission');
    }
  } catch (error) {
    if (error instanceof AuthNodeError) throw error;
    throw cacheIoError(error, 'cache_permission');
  }
}

export async function assertNoSymlink(path: string, allowMissingLeaf: boolean): Promise<void> {
  const absolute = resolve(path);
  const root = parse(absolute).root;
  const parts = absolute.slice(root.length).split(sep).filter(Boolean);
  let current = root;
  for (let index = 0; index < parts.length; index += 1) {
    current = join(current, parts[index] ?? '');
    try {
      const metadata = await lstat(current);
      if (metadata.isSymbolicLink()) throw new AuthNodeError('cache_symlink');
    } catch (error) {
      if (nodeError(error, 'ENOENT') && (allowMissingLeaf || index < parts.length)) return;
      throw error;
    }
  }
}

export function cacheIoError(
  error: unknown,
  fallback: 'cache_read_failed' | 'cache_write_failed' | 'cache_permission',
): AuthNodeError {
  return new AuthNodeError(
    nodeError(error, 'EACCES') || nodeError(error, 'EPERM') ? 'cache_permission' : fallback,
  );
}

export function nodeError(error: unknown, code: string): boolean {
  return (
    error instanceof Error && 'code' in error && (error as NodeJS.ErrnoException).code === code
  );
}
