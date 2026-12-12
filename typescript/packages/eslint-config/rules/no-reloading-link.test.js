import rule from './no-reloading-link.js';
import { testRule } from './rule-tester.js';

testRule(
  'no-reloading-link',
  rule,
  {
    valid: [
      'const link = <AppLink href="/settings">Settings</AppLink>;',
      'const link = <a href="/settings" onClick={navigateInApp}>Settings</a>;',
      'const Link = (props: LinkProps) => <a {...props} href="/settings" />;',
      'const link = <a href="#main">Skip to content</a>;',
      'const link = <a href="https://example.com/settings">Docs</a>;',
      'const link = <a href="//cdn.example.com/settings">Docs</a>;',
      'const link = <a href="mailto:help@example.com">Mail</a>;',
      'const link = <a href="/settings" target="_blank">Settings</a>;',
      'const link = <a href="/report" download="report.csv">Report</a>;',
      'const link = <a href="/licenses.txt?plain=1">Licenses</a>;',
      'const link = <a href={`/api/exports/${id}`}>Export</a>;',
      'const Link = ({ url }: { url: string }) => <a href={url}>Docs</a>;',
      'const Link = ({ base }: { base: string }) => <a href={`${base}/docs`}>Docs</a>;',
    ],
    invalid: [
      ['const link = <a href="/settings">Settings</a>;', 'reload'],
      ['const link = <a href="/settings" target="_self">Settings</a>;', 'reload'],
      ['const link = <a href="/releases/v1.2/notes">Notes</a>;', 'reload'],
      ['const link = <a href="?tab=history">History</a>;', 'reload'],
      ['const Link = ({ id }: { id: string }) => <a href={`/items/${id}`}>Item</a>;', 'reload'],
      ['const Link = ({ id }: { id: string }) => <a href={"/items/" + id}>Item</a>;', 'reload'],
      [
        'const ROUTES = { home: "/" } as const; const link = <a href={ROUTES.home}>Home</a>;',
        'reload',
      ],
      [
        'const Link = ({ id }: { id: string }) => { const base = `/orgs/${id}`; return <a href={`${base}/members`}>Members</a>; };',
        'reload',
      ],
      [
        'const Link = ({ url }: { url?: string }) => <a href={url ?? "/plans"}>Plans</a>;',
        'reload',
      ],
      [
        'const Link = ({ url }: { url: "/plans" | "https://example.com" }) => <a href={url}>Plans</a>;',
        'reload',
      ],
    ],
  },
  { typed: true },
);
