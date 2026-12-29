import { File, Paths } from 'expo-file-system';

const file = new File(Paths.document, 'engine-entry-starts.txt');

function countStart(): number {
  const starts = (file.exists ? Number(file.textSync()) : 0) + 1;
  file.write(String(starts));
  return starts;
}

/** Counts the starts of the app since its data was last cleared, this one included. */
export const starts = countStart();
