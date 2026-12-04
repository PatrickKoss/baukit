import rule from './no-hook-result-prop.js';
import { testRule } from './rule-tester.js';

testRule('no-hook-result-prop', rule, {
  valid: [
    'interface ListProps { teams: readonly Team[] }',
    'interface ListProps { total: ReturnType<typeof sum> }',
    'interface Queries { teams: ReturnType<typeof useTeams> }',
    'function useList(options: { teams: ReturnType<typeof useTeams> }) {}',
  ],
  invalid: [
    ['interface ListProps { readonly teams: ReturnType<typeof useTeams> }', 'result'],
    ['type ListProps = { teams: ReturnType<typeof useTeams> };', 'result'],
    ['function List({ teams }: { teams: ReturnType<typeof useTeams> }) {}', 'result'],
    ['const List = ({ teams }: { teams: ReturnType<typeof useTeams> }) => null;', 'result'],
  ],
});
