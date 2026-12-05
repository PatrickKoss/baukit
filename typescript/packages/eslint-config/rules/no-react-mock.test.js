import rule from './no-react-mock.js';
import { testRule } from './rule-tester.js';

testRule('no-react-mock', rule, {
  valid: ["jest.mock('react-native');", "vi.mock('./react');", "jest.requireActual('react');"],
  invalid: [
    ["jest.mock('react', () => ({ useState: jest.fn() }));", 'mock'],
    ["jest.doMock('react', () => react);", 'mock'],
    ["vi.mock('react');", 'mock'],
  ],
});
