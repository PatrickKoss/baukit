import { File, Paths } from 'expo-file-system';

/** The run scripts for Android and iOS read this file after each launch. */
export function saveResult(result: string): void {
  new File(Paths.document, 'conformance-result.txt').write(result);
}
