import { File, Paths } from 'expo-file-system';

/** The run scripts for Android and iOS read this file after each launch. */
export function saveResult(result: string): void {
  new File(Paths.document, 'conformance-result.txt').write(result);
}

/** The link that the iOS run script left for this launch. iOS asks before it opens a real one. */
export function savedLink(): string | null {
  const file = new File(Paths.document, 'conformance-link.txt');
  return file.exists ? file.textSync().trim() : null;
}
