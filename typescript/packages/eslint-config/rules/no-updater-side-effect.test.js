import rule from './no-updater-side-effect.js';
import { testRule } from './rule-tester.js';

const component = (body) => `function Screen() { const [run, setRun] = useState(); ${body} }`;

testRule('no-updater-side-effect', rule, {
  valid: [
    component('setRun((current) => next(current));'),
    component('setRun((current) => { const copy = new Set(current); copy.add(1); return copy; });'),
    component('setRun(() => () => { void save(); });'),
    component('save(run); setRun(run);'),
    'setSink((event) => { report(event); });',
  ],
  invalid: [
    [component('setRun((current) => { save(current); return current; });'), 'effect'],
    [component('setRun((current) => { void current.save(); return next; });'), 'effect'],
    [
      component(
        'setRun((current) => { if (current) storage.setItem("run", current); return current; });',
      ),
      'effect',
    ],
  ],
});
