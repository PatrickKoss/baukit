import { createHash } from 'node:crypto';
import { readFile } from 'node:fs/promises';
import type { IncomingMessage, ServerResponse } from 'node:http';
import { resolve } from 'node:path';

import {
  contentSecurityPolicyTemplate,
  developmentContentSecurityPolicy,
  hashSource,
  inlineScripts,
  type PolicyOrigins,
  renderPolicyTemplate,
  resolvePolicySlots,
  SECURITY_HEADERS,
  type SlotValues,
  type StyleSources,
} from '@baukit/csp';
import { loadEnv, type Plugin, type ResolvedConfig } from 'vite';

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
const ENV_PREFIXES = ['BAUKIT_WEB_', 'VITE_'];

export interface CspPluginOptions {
  readonly styles: StyleSources;
  /** Policy slots and fixed vendor origins for a build mode. */
  readonly origins: (mode: string) => PolicyOrigins;
  /** Runtime values `vite dev` and `vite preview` use when the environment sets none. */
  readonly runtimeDefaults: RuntimeEnv;
}

interface LocalRuntime {
  readonly body: string;
  readonly slots: SlotValues;
}

export function sha256Base64(text: string): string {
  return createHash('sha256').update(text, 'utf8').digest('base64');
}

export function scriptHashSources(html: string): string[] {
  return inlineScripts(html).map((script) => hashSource(sha256Base64(script)));
}

function assetText(source: string | Uint8Array): string {
  return typeof source === 'string' ? source : new TextDecoder().decode(source);
}

type NextHandler = (error?: unknown) => void;

function isHtml(response: ServerResponse): boolean {
  const type = response.getHeader('content-type');
  return typeof type === 'string' && type.startsWith('text/html');
}

/** Sets the dev policy on HTML responses once Vite has injected its own inline scripts. */
function developmentMiddleware(policyFor: (html: string) => string) {
  return (_request: IncomingMessage, response: ServerResponse, next: NextHandler): void => {
    const end = response.end.bind(response) as (...args: unknown[]) => ServerResponse;
    response.end = ((...args: unknown[]) => {
      const [chunk] = args;
      if (!response.headersSent && isHtml(response) && (typeof chunk === 'string' || chunk instanceof Buffer)) {
        response.setHeader(CSP_HEADER, policyFor(chunk.toString()));
      }
      return end(...args);
    }) as ServerResponse['end'];
    next();
  };
}

interface ConfigRequest {
  readonly url?: string | undefined;
}

interface ConfigResponse {
  setHeader(name: string, value: string): unknown;
  end(body: string): unknown;
}

/** Answers `/runtime-config.json` the way the image does, with `no-store`. */
export function runtimeConfigMiddleware(body: string) {
  return (request: ConfigRequest, response: ConfigResponse, next: NextHandler): void => {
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

async function localRuntime(config: ResolvedConfig, defaults: RuntimeEnv): Promise<LocalRuntime> {
  const specs = await readRuntimeValueSpecs(config.root);
  const values = runtimeValues(specs, loadEnv(config.mode, config.envDir, ENV_PREFIXES), defaults);
  return {
    body: `${JSON.stringify(runtimeConfigBody(specs, values))}\n`,
    slots: policySlotValues(specs, values),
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
            { styles: options.styles, origins, scriptHashes: scriptHashSources(html) },
            hmrOrigins,
          ),
        ),
      );
    },
    async configurePreviewServer(server) {
      const { body, slots } = await runtime();
      const outDir = resolve(server.config.root, server.config.build.outDir);
      const template = await readFile(resolve(outDir, POLICY_TEMPLATE_FILE), 'utf8');
      const policy = renderPolicyTemplate(template, slots);
      server.middlewares.use(runtimeConfigMiddleware(body));
      server.middlewares.use((_request, response, next) => {
        response.setHeader(CSP_HEADER, policy);
        for (const [name, value] of Object.entries(SECURITY_HEADERS)) {
          response.setHeader(name, value);
        }
        next();
      });
    },
    generateBundle(_outputOptions, bundle) {
      const hashes = Object.values(bundle)
        .filter((output) => output.type === 'asset' && output.fileName.endsWith('.html'))
        .flatMap((output) => (output.type === 'asset' ? scriptHashSources(assetText(output.source)) : []));
      const template = contentSecurityPolicyTemplate({
        styles: options.styles,
        origins: options.origins(resolved().mode),
        scriptHashes: hashes,
      });
      this.emitFile({ type: 'asset', fileName: POLICY_TEMPLATE_FILE, source: `${template}\n` });
    },
  };
}
