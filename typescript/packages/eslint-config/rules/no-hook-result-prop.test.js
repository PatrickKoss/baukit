import rule from './no-hook-result-prop.js';
import { testRule } from './rule-tester.js';

const hooks = `
interface Team { readonly id: string }
interface Theme { readonly colors: { readonly text: string } }
type ThemeName = 'light' | 'dark';
interface QueryResult<T> { readonly data: T | undefined; refetch(): void }
declare function useTeams(): QueryResult<Team[]>;
declare function useTeamList(): readonly Team[];
declare function useTheme(): Theme;
declare function useThemeName(): ThemeName;
declare function useStyles(): { readonly title: { readonly fontSize: number } };
declare function useForm(): { readonly name: string; submit: () => void };
declare function useMaybeTheme(): Theme | undefined;
declare function usePair(): readonly [string, (next: string) => void];
declare function sum(): number;
`;

testRule(
  'no-hook-result-prop',
  rule,
  {
    valid: [
      'interface ListProps { teams: readonly Team[] }',
      'interface ListProps { total: ReturnType<typeof sum> }',
      'interface Queries { teams: ReturnType<typeof useTeams> }',
      'function useList(options: { teams: ReturnType<typeof useTeams> }) {}',
      'interface AppearanceProps { theme: ReturnType<typeof useTheme> }',
      'interface AppearanceProps { name: ReturnType<typeof useThemeName> }',
      'interface AppearanceProps { theme: ReturnType<typeof useMaybeTheme> }',
      'interface ListProps { teams: ReturnType<typeof useTeamList> }',
      'interface ListProps { pair: ReturnType<typeof usePair> }',
      'interface TitleProps { styles: ReturnType<typeof useStyles> }',
    ].map((code) => hooks + code),
    invalid: [
      ['interface ListProps { readonly teams: ReturnType<typeof useTeams> }', 'result'],
      ['type ListProps = { teams: ReturnType<typeof useTeams> };', 'result'],
      ['function List({ teams }: { teams: ReturnType<typeof useTeams> }) {}', 'result'],
      ['const List = ({ teams }: { teams: ReturnType<typeof useTeams> }) => null;', 'result'],
      ['interface FormProps { form: ReturnType<typeof useForm> }', 'result'],
    ].map(([code, ...ids]) => [hooks + code, ...ids]),
  },
  { typed: true },
);
