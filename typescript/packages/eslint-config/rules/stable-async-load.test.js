import { testRule } from './rule-tester.js';
import rule from './stable-async-load.js';

const component = (body) => `function Screen({ load, id }) { ${body} }`;

testRule('stable-async-load', rule, {
  valid: [
    component('useAsyncData(load);'),
    component('useAsyncData(undefined);'),
    component('useAsyncData(useCallback(() => fetchUser(id), [id]));'),
    component('const get = useCallback(() => fetchUser(id), [id]); useAsyncData(get);'),
    `const get = () => fetchUsers(); ${component('useAsyncData(get);')}`,
    `${component('useAsyncData(get);')} function get() { return fetchUsers(); }`,
  ],
  invalid: [
    [component('useAsyncData(() => fetchUser(id));'), 'unstable'],
    [component('useAsyncData(id ? () => fetchUser(id) : undefined);'), 'unstable'],
    [component('const get = () => fetchUser(id); useAsyncData(get);'), 'unstable'],
    [component('function get() { return fetchUser(id); } useAsyncData(get);'), 'unstable'],
    [component('const get = id ? () => fetchUser(id) : undefined; useAsyncData(get);'), 'unstable'],
  ],
});
