import { createHash } from 'node:crypto';
import { readFile } from 'node:fs/promises';
import type { IncomingMessage, ServerResponse } from 'node:http';
import { resolve } from 'node:path';

import {
  addScriptIntegrity,
  contentSecurityPolicyTemplate,
  type CspReporting,
  developmentContentSecurityPolicy,
  hashSource,
  inlineScripts,
  insertImportMap,
  integrityImportMap,
  integrityValue,
  paymentPageContentSecurityPolicyTemplate,
  type PaymentPageOptions,
  type PolicyOrigins,
  renderPolicyTemplate,
  resolvePolicySlots,
  securityHeaders,
  type SlotValues,
  type StyleSources,
} from '@baukit/csp';
import {
  loadEnv,
  type Plugin,
  type ResolvedConfig,
  type ResolveModulePreloadDependenciesFn,
  type Rollup,
} from 'vite';

import {
  policySlotValues,
  readRuntimeValueSpecs,
  runtimeConfigBody,
  runtimeValues,
  type RuntimeEnv,
} from './runtime-values.ts';

export const POLICY_TEMPLATE_FILE = 'csp-template.txt';
export const RUNTIME_CONFIG_PATH = '/runtime-config.json';
export const CSP_HEADER = 'Content-Security-Policy';
/** The nginx route in `nginx/default.conf` that logs violation reports for Loki. */
export const CSP_REPORTING: CspReporting = { endpoint: '/csp-reports' };

/** The payment provider whose iframe the app embeds. */
export type PaymentProvider = Pick<PaymentPageOptions, 'providerFrames' | 'providerScripts'>;

const ENV_PREFIXES = ['BAUKIT_WEB_', 'VITE_'];

export interface CspPluginOptions {
  readonly styles: StyleSources;
  /** Adds `blob:` to `worker-src`, which Clerk's browser SDK needs for its timers. */
  readonly blobWorkers?: boolean;
  /** Policy slots and fixed vendor origins for a build mode. */
  readonly origins: (mode: string) => PolicyOrigins;
  /** Set when the app embeds payment fields. Builds then use the strict payment page policy. */
  readonly payment?: PaymentProvider | undefined;
  /** Runtime values `vite dev` and `vite preview` use when the environment sets none. */
  readonly runtimeDefaults: RuntimeEnv;
}

interface LocalRuntime {
  readonly body: string;
  readonly slots: SlotValues;
  readonly popupSignIn: boolean;
}

export function sha256Base64(text: string): string {
  return createHash('sha256').update(text, 'utf8').digest('base64');
}

/** The `integrity` value of a script, `sha384-<base64>`. */
export function scriptIntegrity(source: string | Uint8Array): string {
  return integrityValue(createHash('sha384').update(source).digest('base64'));
}

export function scriptHashSources(html: string): string[] {
  return inlineScripts(html).map((script) => hashSource(sha256Base64(script)));
}

function assetText(source: string | Uint8Array): string {
  return typeof source === 'string' ? source : new TextDecoder().decode(source);
}

/** The integrity of every emitted JavaScript file, keyed by the URL the page loads it from. */
export function bundleIntegrity(bundle: Rollup.OutputBundle, base: string): Record<string, string> {
  return Object.fromEntries(
    Object.values(bundle)
      .filter((output) => /\.m?js$/u.test(output.fileName))
      .map((output) => [
        `${base}${output.fileName}`,
        scriptIntegrity(output.type === 'chunk' ? output.code : output.source),
      ]),
  );
}

/** The policy template of a build: the payment page policy when the app embeds payment fields. */
export function builtPolicyTemplate(
  options: Pick<CspPluginOptions, 'styles' | 'blobWorkers' | 'origins' | 'payment'>,
  mode: string,
  scriptHashes: readonly string[],
  integrity: Readonly<Record<string, string>>,
): string {
  const origins = options.origins(mode);
  if (options.payment === undefined) {
    return contentSecurityPolicyTemplate({
      styles: options.styles,
      blobWorkers: options.blobWorkers === true,
      origins,
      scriptHashes,
      reporting: CSP_REPORTING,
    });
  }
  return paymentPageContentSecurityPolicyTemplate({
    ...options.payment,
    connect: [origins.api, origins.issuer, ...(origins.vendorConnect ?? [])].filter(
      (origin) => origin !== undefined,
    ),
    scriptHashes,
    scriptIntegrity: Object.values(integrity),
    reporting: CSP_REPORTING,
  });
}

/** Pins every first-party script of a page: `integrity` on its tags, an import map for `import()`. */
export function pinScripts(html: string, integrity: Readonly<Record<string, string>>): string {
  const pinned = addScriptIntegrity(html, (url) => integrity[url]);
  return Object.keys(integrity).length === 0
    ? pinned
    : insertImportMap(pinned, integrityImportMap(integrity));
}

type NextHandler = (error?: unknown) => void;

function isHtml(response: ServerResponse): boolean {
  const type = response.getHeader('content-type');
  return typeof type === 'string' && type.startsWith('text/html');
}

/** Sets the dev policy on HTML responses once Vite has injected its own inline scripts. */
function developmentMiddleware(policyFor: (html: string) => string) {
  return (_request: IncomingMessage, response: ServerResponse, next: NextHandler): void => {
    const end = response.end.bind(response);
    response.end = new Proxy(end, {
      apply(_target, _self, args: Parameters<typeof end>) {
        const chunk: unknown = args[0];
        if (
          !response.headersSent &&
          isHtml(response) &&
          (typeof chunk === 'string' || chunk instanceof Buffer)
        ) {
          response.setHeader(CSP_HEADER, policyFor(chunk.toString()));
        }
        return end(...args);
      },
    });
    next();
  };
}

interface PageRequest {
  readonly url?: string | undefined;
}

interface HeaderResponse {
  setHeader(name: string, value: string): unknown;
}

interface ConfigResponse extends HeaderResponse {
  end(body: string): unknown;
}

/** Answers `/runtime-config.json` the way the image does, with `no-store`. */
export function runtimeConfigMiddleware(body: string) {
  return (request: PageRequest, response: ConfigResponse, next: NextHandler): void => {
    const [path] = (request.url ?? '').split('?');
    if (path !== RUNTIME_CONFIG_PATH) {
      next();
      return;
    }
    response.setHeader('Content-Type', 'application/json');
    response.setHeader('Cache-Control', 'no-store');
    response.end(body);
  };
}

/** Sends the policy and the security headers the image sends for the same request. */
export function securityHeadersMiddleware(policy: string, popupSignIn: boolean) {
  return (request: PageRequest, response: HeaderResponse, next: NextHandler): void => {
    const headers = securityHeaders({ popupSignIn, requestUrl: request.url ?? '/' });
    response.setHeader(CSP_HEADER, policy);
    for (const [name, value] of Object.entries(headers)) {
      response.setHeader(name, value);
    }
    next();
  };
}

/**
 * Keeps the module preloads Vite writes into the HTML, which `pinScripts` gives an `integrity`, and
 * drops those its runtime helper adds for `import()`. WebKit does not apply the import map's
 * integrity to such a link, so it downloaded each of those chunks twice.
 */
export const preloadOnlyFromHtml: ResolveModulePreloadDependenciesFn = (
  _file,
  deps,
  { hostType },
) => (hostType === 'html' ? deps : []);

async function localRuntime(config: ResolvedConfig, defaults: RuntimeEnv): Promise<LocalRuntime> {
  const specs = await readRuntimeValueSpecs(config.root);
  const values = runtimeValues(specs, loadEnv(config.mode, config.envDir, ENV_PREFIXES), defaults);
  return {
    body: `${JSON.stringify(runtimeConfigBody(specs, values))}\n`,
    slots: policySlotValues(specs, values),
    popupSignIn: values['POPUP_SIGN_IN'] === 'true',
  };
}

/**
 * Writes `dist/csp-template.txt` with a hash for every inline script and a slot for every runtime
 * origin. `vite dev` and `vite preview` serve `/runtime-config.json` from `BAUKIT_WEB_*` (or the
 * older `VITE_*`) variables and fill the policy from the same values.
 */
export function contentSecurityPolicyPlugin(options: CspPluginOptions): Plugin {
  let config: ResolvedConfig | undefined;
  const resolved = (): ResolvedConfig => {
    if (config === undefined) {
      throw new Error('The CSP plugin ran before Vite resolved its config.');
    }
    return config;
  };
  const runtime = (): Promise<LocalRuntime> => localRuntime(resolved(), options.runtimeDefaults);
  return {
    name: 'baukit-content-security-policy',
    enforce: 'post',
    config: () => ({ build: { modulePreload: { resolveDependencies: preloadOnlyFromHtml } } }),
    configResolved(value) {
      config = value;
    },
    async configureServer(server) {
      const { body, slots } = await runtime();
      const origins = resolvePolicySlots(options.origins(resolved().mode), slots);
      const hmrPort = server.config.server.hmr === false ? undefined : server.config.server.port;
      const hmrOrigins =
        hmrPort === undefined
          ? []
          : [`ws://localhost:${String(hmrPort)}`, `ws://127.0.0.1:${String(hmrPort)}`];
      server.middlewares.use(runtimeConfigMiddleware(body));
      server.middlewares.use(
        developmentMiddleware((html) =>
          developmentContentSecurityPolicy(
            {
              styles: options.styles,
              blobWorkers: options.blobWorkers === true,
              origins,
              scriptHashes: scriptHashSources(html),
            },
            hmrOrigins,
          ),
        ),
      );
    },
    async configurePreviewServer(server) {
      const { body, slots, popupSignIn } = await runtime();
      const outDir = resolve(server.config.root, server.config.build.outDir);
      const template = await readFile(resolve(outDir, POLICY_TEMPLATE_FILE), 'utf8');
      const policy = renderPolicyTemplate(template, slots);
      server.middlewares.use(runtimeConfigMiddleware(body));
      server.middlewares.use(securityHeadersMiddleware(policy, popupSignIn));
    },
    generateBundle: {
      // Vite rewrites chunks with import() in its own generateBundle, so integrity comes after it.
      order: 'post',
      handler(_outputOptions, bundle) {
        const integrity = bundleIntegrity(bundle, resolved().base);
        const hashes: string[] = [];
        for (const output of Object.values(bundle)) {
          if (output.type !== 'asset' || !output.fileName.endsWith('.html')) {
            continue;
          }
          output.source = pinScripts(assetText(output.source), integrity);
          hashes.push(...scriptHashSources(output.source));
        }
        const template = builtPolicyTemplate(options, resolved().mode, hashes, integrity);
        this.emitFile({ type: 'asset', fileName: POLICY_TEMPLATE_FILE, source: `${template}\n` });
      },
    },
  };
}
