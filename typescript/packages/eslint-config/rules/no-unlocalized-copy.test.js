import rule from './no-unlocalized-copy.js';
import { testRule } from './rule-tester.js';

testRule('no-unlocalized-copy', rule, {
  valid: [
    'const A = () => <p>{t("hello")}</p>;',
    'const A = () => <button aria-label={t("close")}>×</button>;',
    'const A = () => <div className="primary" data-testid="save-button" />;',
    'const A = () => <span>123</span>;',
    'const A = () => <span>—</span>;',
    'const A = () => <input placeholder={t("email")} />;',
    'const A = () => <View accessibilityValue={{ text: t("progress") }} />;',
    'let dynamic = "Loading"; dynamic = t("ready"); const A = () => <p>{dynamic}</p>;',
  ],
  invalid: [
    ['const A = () => <p>Save changes</p>;', 'copy'],
    ['const A = () => <button aria-label="Close dialog">×</button>;', 'copy'],
    ['const A = () => <input placeholder="Enter email" />;', 'copy'],
    ['const A = () => <img alt="User avatar" />;', 'copy'],
    ['const A = () => <p>{"Hardcoded text"}</p>;', 'copy'],
    ['const A = () => <p>{`Hello ${name}`}</p>;', 'copy'],
    ['const A = () => <p>{ok ? "Saved" : t("error")}</p>;', 'copy'],
    ['const title = "Settings"; const A = () => <h1>{title}</h1>;', 'copy'],
    ['const copy = { label: "Continue" }; const A = () => <Button label={copy.label} />;', 'copy'],
    ['const A = () => <View accessibilityValue={{ text: "Step one" }} />;', 'copy'],
    ['const A = () => <p>{["Part", "two"].join(" ")}</p>;', 'copy'],
  ],
});

testRule(
  'no-unlocalized-copy (options)',
  rule,
  {
    valid: [
      'const A = () => <span>English</span>;',
      'const A = () => <span>Deutsch</span>;',
      'const A = () => <BrandLogo alt="Redemut" />;',
      'const A = () => <Trans>Raw key</Trans>;',
      'const A = () => <Icon label="chevron" />;',
    ],
    invalid: [
      ['const A = () => <span>Save</span>;', 'copy'],
      ['const A = () => <Card subtitle="Recent activity" />;', 'copy'],
    ],
  },
  {
    options: [
      {
        allowedText: ['English', 'Deutsch', 'Redemut'],
        copyProps: ['subtitle'],
        ignoredComponents: ['Trans', 'Icon'],
      },
    ],
  },
);
