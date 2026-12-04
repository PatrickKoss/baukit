export const TRACE_PACKAGE = '@baukit/trace-validation';

export interface PackageSources {
  readonly directory: string;
  readonly manifest: Readonly<Record<string, unknown>>;
  readonly files: readonly { readonly path: string; readonly text: string }[];
}

const RUNTIME_DEPENDENCY_FIELDS = ['dependencies', 'peerDependencies', 'optionalDependencies'];
const TEST_FILE = /\.test\.tsx?$/;
const IMPORT =
  /(?:from\s*|import\s*\(?\s*|require\s*\(\s*)['"]@baukit\/trace-validation(?:\/[^'"]*)?['"]/;

/** Every place a package could ship `@baukit/trace-validation` to production. */
export function productionImports(packages: readonly PackageSources[]): string[] {
  return packages.flatMap((source) => [
    ...RUNTIME_DEPENDENCY_FIELDS.filter((field) => listsTracePackage(source.manifest[field])).map(
      (field) => `${source.directory}/package.json lists ${TRACE_PACKAGE} in ${field}`,
    ),
    ...source.files
      .filter((file) => !TEST_FILE.test(file.path) && IMPORT.test(file.text))
      .map((file) => `${file.path} imports ${TRACE_PACKAGE} outside a *.test.ts file`),
  ]);
}

const listsTracePackage = (field: unknown): boolean =>
  typeof field === 'object' && field !== null && TRACE_PACKAGE in field;
