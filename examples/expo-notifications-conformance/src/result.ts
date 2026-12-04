import { File, Paths } from 'expo-file-system';

/** `scripts/expo-android-conformance.sh` reads this file after each launch. */
export function saveResult(result: string): void {
  new File(Paths.document, 'conformance-result.txt').write(result);
}
