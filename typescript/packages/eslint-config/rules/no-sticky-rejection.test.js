import rule from './no-sticky-rejection.js';
import { testRule } from './rule-tester.js';

const field = (statement, rest = '') =>
  `class Client { #loading: Promise<Sdk> | undefined; load() { ${statement} } ${rest} }`;
const variable = (statement) =>
  `let loading: Promise<Sdk> | undefined; function load() { ${statement} }`;

testRule('no-sticky-rejection', rule, {
  valid: [
    'let count: number | undefined; count ??= load();',
    'const load = retryableOnce(() => import("sdk"));',
    variable('loading ??= start().finally(reset);'),
    variable('loading ??= start().catch(reset);'),
    variable('loading ??= start().then(use, reset);'),
    variable('loading ??= start(); try { await loading; } catch { loading = undefined; }'),
    variable('loading ??= start(); loading.catch(() => { loading = undefined; });'),
    field(
      'this.#loading ??= start(); this.#loading.finally(() => { this.#loading = undefined; });',
    ),
    field('this.#loading ??= this.start();', 'async start() { try { await open(); } catch { } }'),
    field('this.#loading ??= this.machine.load().then(use);'),
    'async function run() { let user: Promise<User> | undefined; user ??= load(); }',
    'let closing: Promise<void> | undefined; function close() { closing ??= store.close(); }',
    'let ready: Promise<void> | undefined; ready ??= i18n.use(react).init({}).then(() => undefined);',
    'let storage: Promise<S> | undefined; storage ??= HydratedAnalyticsStorage.load({});',
  ],
  invalid: [
    [variable('loading ??= start();'), 'sticky'],
    [variable('loading ??= start(); loading = undefined;'), 'sticky'],
    [field('this.#loading ??= start().then(use);'), 'sticky'],
    ['let sdk; function load() { sdk ??= import("sdk"); }', 'sticky'],
    [
      field(
        'this.#loading ??= this.start();',
        'async start() { try { await open(); } catch (error) { throw new Error("x", { cause: error }); } }',
      ),
      'sticky',
    ],
  ],
});
