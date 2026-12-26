import type { Linter } from 'eslint';

export interface ConfigOptions {
  readonly files?: string[];
}

export interface ScriptConfigOptions extends ConfigOptions {
  readonly globals?: Linter.Globals;
}

export declare const sourceFiles: string[];
export declare const testFiles: string[];
export declare const scriptFiles: string[];
export declare const consoleSinkFiles: string[];
export declare const baseRules: Linter.RulesRecord;
export declare const testRelaxedRules: Linter.RulesRecord;
export declare function scripts(options?: ScriptConfigOptions): Linter.Config[];

export interface ProjectOptions {
  /** Directory of the `eslint.config.js`, usually `import.meta.dirname`. */
  readonly root: string;
  /** tsconfig globs for type information. The nearest `tsconfig.json` is the default. */
  readonly tsconfigs?: string[];
  /** Plain JavaScript that runs in a browser. The default is `public/` and `*.browser.{js,mjs}`. */
  readonly browserFiles?: string[];
  /**
   * Variables and types `@tanstack/query/exhaustive-deps` accepts outside the query key, such as an
   * injected API client. Only for values that never change what the query returns.
   */
  readonly stableQueryDeps?: { readonly variables?: string[]; readonly types?: string[] };
}

export interface LocalizedOptions {
  /** Exact trimmed strings allowed in JSX without translation, such as brand names. */
  readonly allowedText?: string[];
  /** Additional JSX prop names that hold user-visible copy. */
  readonly copyProps?: string[];
  /** JSX component names whose children and props are skipped by `no-unlocalized-copy`. */
  readonly ignoredComponents?: string[];
  /** Hardcoded locale strings explicitly allowed in `Intl` formatters. */
  readonly allowedLocales?: string[];
}

export interface ExtensionOptions extends ProjectOptions {
  /** Enable `baukit/no-unlocalized-copy` and `baukit/no-implicit-locale-format`. */
  readonly localized?: boolean | LocalizedOptions;
}

export interface AppOptions extends ExtensionOptions {
  /** Paths of the files that may hold raw colors. */
  readonly tokenFiles?: string[];
}

export interface WebAppOptions extends AppOptions {
  /**
   * Globs of TanStack Router file routes, usually every `.tsx` file under `src/routes`. These files may
   * export `Route` next to the component and throw `redirect()` or `notFound()` from
   * `@tanstack/router-core`.
   */
  readonly tanstackRouteFiles?: string[];
}

export interface LibraryOptions extends ProjectOptions {
  /**
   * TypeScript files of packages that a mobile app loads. They get the rules for code on a device,
   * such as `baukit/no-missing-hermes-api`. Tests and `.web` files stay out.
   */
  readonly deviceFiles?: string[];
}

export declare function webApp(options: WebAppOptions): Linter.Config[];
export declare function mobileApp(options: AppOptions): Linter.Config[];
export declare function extension(options: ExtensionOptions): Linter.Config[];
export declare function library(options: LibraryOptions): Linter.Config[];
