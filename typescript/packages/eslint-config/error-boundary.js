import { readFileSync } from 'node:fs';
import { dirname, join, relative } from 'node:path';
import ts from 'typescript';
import { findPackage } from './repository.js';

const TELEMETRY_PACKAGE = /^@baukit\/telemetry-(web|native)(\/|$)/;
const BOUNDARIES = new Set(['AppErrorBoundary', 'TelemetryErrorBoundary']);
const NATIVE_ROOTS = new Set(['app/_layout.tsx', 'src/app/_layout.tsx']);
const TEST_FILE = /\.(test|spec)\.[jt]sx$/;
const JSX_FILE = /\.[jt]sx$/;

function isJsx(node) {
  return ts.isJsxElement(node) || ts.isJsxSelfClosingElement(node) || ts.isJsxFragment(node);
}

/** The JSX in `node` that no other JSX contains. */
function outermostJsx(node) {
  if (isJsx(node)) return [node];
  const found = [];
  ts.forEachChild(node, (child) => {
    found.push(...outermostJsx(child));
  });
  return found;
}

/** JSX passed to `root.render(...)`. */
function renderedJsx(node) {
  const found = [];
  const visit = (child) => {
    if (
      ts.isCallExpression(child) &&
      ts.isPropertyAccessExpression(child.expression) &&
      child.expression.name.text === 'render'
    ) {
      found.push(...child.arguments.flatMap(outermostJsx));
    }
    ts.forEachChild(child, visit);
  };
  visit(node);
  return found;
}

function identifiers(node) {
  if (ts.isIdentifier(node)) return [node.text];
  const found = [];
  ts.forEachChild(node, (child) => {
    found.push(...identifiers(child));
  });
  return found;
}

/** Follows components through the source files of one package. */
class Components {
  #files = new Map();
  #options;

  constructor(directory) {
    const path = ts.findConfigFile(directory, ts.sys.fileExists);
    const { config } = path === undefined ? {} : ts.readConfigFile(path, ts.sys.readFile);
    this.#options = ts.parseJsonConfigFileContent(
      config ?? {},
      ts.sys,
      path === undefined ? directory : dirname(path),
    ).options;
  }

  parse(path) {
    const source =
      this.#files.get(path) ??
      ts.createSourceFile(path, readFileSync(path, 'utf8'), ts.ScriptTarget.Latest, true);
    this.#files.set(path, source);
    return source;
  }

  #resolve(source, specifier) {
    const { resolvedModule } = ts.resolveModuleName(
      specifier,
      source.fileName,
      this.#options,
      ts.sys,
    );
    const local = resolvedModule !== undefined && !resolvedModule.isExternalLibraryImport;
    return local ? this.parse(resolvedModule.resolvedFileName) : undefined;
  }

  /** The import that binds `name` in `source`. */
  #imported(source, name) {
    for (const statement of source.statements.filter(ts.isImportDeclaration)) {
      const clause = statement.importClause;
      const specifier = statement.moduleSpecifier.text;
      if (clause?.name?.text === name) return { specifier, name: 'default' };
      const bindings = clause?.namedBindings;
      if (bindings === undefined || !ts.isNamedImports(bindings)) continue;
      const element = bindings.elements.find((candidate) => candidate.name.text === name);
      if (element !== undefined) {
        return { specifier, name: (element.propertyName ?? element.name).text };
      }
    }
    return undefined;
  }

  /** True when the component `name` of `source` renders a boundary around its content. */
  #isProtected(source, name, seen) {
    const key = `${source.fileName}:${name}`;
    if (seen.has(key)) return false;
    const visited = new Set(seen).add(key);
    const imported = this.#imported(source, name);
    if (imported !== undefined) return this.#isProtectedExport(source, imported, visited);
    return source.statements
      .filter((statement) => declares(statement, name))
      .some((statement) => this.#protectsAny(source, outermostJsx(statement), visited));
  }

  #isProtectedExport(source, { specifier, name }, seen) {
    if (TELEMETRY_PACKAGE.test(specifier)) return BOUNDARIES.has(name);
    const target = this.#resolve(source, specifier);
    return target !== undefined && this.exportIsProtected(target, name, seen);
  }

  exportIsProtected(source, name, seen = new Set()) {
    const key = `${source.fileName}:export ${name}`;
    if (seen.has(key)) return false;
    const visited = new Set(seen).add(key);
    return (
      (name !== 'default' && this.#isProtected(source, name, visited)) ||
      source.statements.some((statement) => this.#exports(source, statement, name, visited))
    );
  }

  #exports(source, statement, name, seen) {
    if (name === 'default' && isDefaultExport(statement)) {
      return (
        this.#protectsAny(source, outermostJsx(statement), seen) ||
        (ts.isExportAssignment(statement) &&
          identifiers(statement.expression).some((id) => this.#isProtected(source, id, seen)))
      );
    }
    if (!ts.isExportDeclaration(statement)) return false;
    const exported = exportedName(statement, name);
    if (exported === undefined) return false;
    const specifier = statement.moduleSpecifier?.text;
    return specifier === undefined
      ? this.#isProtected(source, exported, seen)
      : this.#isProtectedExport(source, { specifier, name: exported }, seen);
  }

  #protectsAny(source, elements, seen) {
    return elements.some((element) => this.protects(source, element, seen));
  }

  /** True when `element`, or the only element inside it, is a boundary. */
  protects(source, element, seen = new Set()) {
    if (!ts.isJsxFragment(element)) {
      const { tagName } = ts.isJsxElement(element) ? element.openingElement : element;
      if (ts.isIdentifier(tagName) && this.#isProtected(source, tagName.text, seen)) return true;
    }
    const children = (element.children ?? []).flatMap(outermostJsx);
    return children.length === 1 && this.protects(source, children[0], seen);
  }
}

function declares(statement, name) {
  if (ts.isVariableStatement(statement)) {
    return statement.declarationList.declarations.some(
      (declaration) => ts.isIdentifier(declaration.name) && declaration.name.text === name,
    );
  }
  const isComponent = ts.isFunctionDeclaration(statement) || ts.isClassDeclaration(statement);
  return isComponent && statement.name?.text === name;
}

function isDefaultExport(statement) {
  return (
    ts.isExportAssignment(statement) ||
    (ts.canHaveModifiers(statement) &&
      ts
        .getModifiers(statement)
        ?.some((modifier) => modifier.kind === ts.SyntaxKind.DefaultKeyword) === true)
  );
}

/** The name `statement` exports as `name`, as its own module calls it. */
function exportedName(statement, name) {
  if (statement.exportClause === undefined) return name === 'default' ? undefined : name;
  if (!ts.isNamedExports(statement.exportClause)) return undefined;
  const element = statement.exportClause.elements.find((candidate) => candidate.name.text === name);
  return (element?.propertyName ?? element?.name)?.text;
}

function nativeProblems(components, directory, files) {
  return files
    .filter((path) => NATIVE_ROOTS.has(relative(directory, path)))
    .filter((path) => !components.exportIsProtected(components.parse(path), 'default'));
}

/** An app may render a config failure outside the boundary, so one protected render is enough. */
function webProblems(components, files) {
  const renders = files
    .filter((path) => !TEST_FILE.test(path))
    .map((path) => components.parse(path))
    .flatMap((source) => renderedJsx(source).map((element) => ({ source, element })));
  const safe = renders.some(({ source, element }) => components.protects(source, element));
  return safe ? [] : renders.slice(0, 1).map(({ source }) => source.fileName);
}

/** App roots that do not render a baukit error boundary. `kindOf` names the kind of a package. */
export function errorBoundaryProblems(root, tracked, kindOf) {
  const packages = new Map();
  for (const path of tracked
    .filter((file) => JSX_FILE.test(file))
    .map((file) => join(root, file))) {
    const { directory, manifest } = findPackage(root, dirname(path));
    const entry = packages.get(directory) ?? { kind: kindOf(directory, manifest ?? {}), files: [] };
    entry.files.push(path);
    packages.set(directory, entry);
  }
  return [...packages].flatMap(([directory, { kind, files }]) => {
    if (kind !== 'mobileApp' && kind !== 'webApp') return [];
    const components = new Components(directory);
    const unprotected =
      kind === 'mobileApp'
        ? nativeProblems(components, directory, files)
        : webProblems(components, files);
    const telemetry = kind === 'mobileApp' ? 'telemetry-native' : 'telemetry-web';
    return unprotected.map((path) => ({
      path,
      problem: `the app root does not render AppErrorBoundary from @baukit/${telemetry}`,
    }));
  });
}
