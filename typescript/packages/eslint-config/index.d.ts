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
export declare function base(options?: ConfigOptions): Linter.Config[];
export declare function react(options?: ConfigOptions): Linter.Config[];
export declare function scripts(options?: ScriptConfigOptions): Linter.Config[];

export interface ProjectOptions {
  /** Directory of the `eslint.config.js`, usually `import.meta.dirname`. */
  readonly root: string;
  /** tsconfig globs for type information. The nearest `tsconfig.json` is the default. */
  readonly tsconfigs?: string[];
  /** Plain JavaScript that runs in a browser. The default is `public/`. */
  readonly browserFiles?: string[];
}

export interface AppOptions extends ProjectOptions {
  /** Paths of the files that may hold raw colors. */
  readonly tokenFiles?: string[];
}

export declare function webApp(options: AppOptions): Linter.Config[];
export declare function mobileApp(options: AppOptions): Linter.Config[];
export declare function extension(options: ProjectOptions): Linter.Config[];
export declare function library(options: ProjectOptions): Linter.Config[];
