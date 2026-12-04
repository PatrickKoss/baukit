import rule from './no-setter-bag.js';
import { testRule } from './rule-tester.js';

const setter = (name) => `${name}: Dispatch<SetStateAction<string>>;`;

testRule('no-setter-bag', rule, {
  valid: [
    `interface Form { ${setter('setName')} ${setter('setCity')} }`,
    'interface Form { rename(name: string): void; move(city: string): void; save(): void }',
  ],
  invalid: [
    [`interface Form { ${setter('setName')} ${setter('setCity')} ${setter('setZip')} }`, 'bag'],
    [
      'type Form = { a: React.Dispatch<string>; b: React.Dispatch<string>; c: React.Dispatch<string> };',
      'bag',
    ],
  ],
});
