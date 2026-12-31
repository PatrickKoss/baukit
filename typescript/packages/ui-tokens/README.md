# `@baukit/ui-tokens`

A dependency-free design-token schema, validator, accessibility checker, and deterministic compiler for web and React Native.

## Define and validate tokens

```ts
import { checkContrast, parseTokens, type DesignTokens } from '@baukit/ui-tokens';

const tokens = parseTokens(untrustedJson);
const violations = checkContrast(tokens);
```

Colors are opaque `#RGB` or `#RRGGBB` sRGB values with light and dark variants. Color leaves require at least a semantic group and name. Typography, space, radius, motion, and elevation are named scales. `contrastPairs` declares foreground/background semantic paths; normal text must reach 4.5:1 and entries marked `largeText` must reach 3:1 in both themes. Validation errors include paths such as `$.color.text.primary.light`, while contrast failures include the calculated ratio.

Validation is handwritten rather than Zod-based: the schema is small, this keeps production dependencies at zero, and it enables diagnostics tailored to semantic token paths.

## Work with colors

The color helpers accept three- or six-digit hexadecimal sRGB colors, with an
optional `#`. Normalized and calculated colors use lowercase `#rrggbb` form.

```ts
import {
  blendColors,
  chooseReadableForeground,
  hexToRgb,
  normalizeHexColor,
  rgbToHex,
} from '@baukit/ui-tokens';

normalizeHexColor('09C'); // '#0099cc'
hexToRgb('#0099cc'); // { r: 0, g: 153, b: 204 }
rgbToHex({ r: 0, g: 153, b: 204 }); // '#0099cc'
blendColors('#ffffff', '#000000', 0.25); // '#404040'

const foreground = chooseReadableForeground('#005fcc', ['#ffffff', '#111111'], 4.5);
// { foreground: '#ffffff', ratio: 5.98..., meetsThreshold: true }
```

`blendColors` clamps its ratio to `[0, 1]`. `chooseReadableForeground` returns
the first candidate that meets the threshold. If none passes, it returns the
candidate with the highest ratio and sets `meetsThreshold` to `false`.

## Derive readable roles from a chosen color

A color that a person picks is not readable everywhere. `deriveAccentRoles` takes that color, the mode and every
surface that accent elements sit on, and returns four colors:

| Role      | Use                            | Limit                                  |
| --------- | ------------------------------ | -------------------------------------- |
| `fill`    | Background of a button         | The chosen color, unchanged            |
| `onFill`  | Text on `fill`, black or white | 4.5:1 on `fill`                        |
| `text`    | Text and links                 | 4.5:1 on every surface and on its tint |
| `control` | Icons, borders, the focus ring | 3:1 on every surface and on its tint   |

```ts
import { accentTint, deriveAccentRoles } from '@baukit/ui-tokens';

const surfaces = ['#ffffff', '#f4f6f8'];
deriveAccentRoles({ color: '#ffcc00', mode: 'light', surfaces });
// { fill: '#ffcc00', onFill: '#000000', text: '#856a00', control: '#a68500' }

accentTint('#ffcc00', '#ffffff'); // the background of a selected row
```

`text` and `control` keep the hue. They are the chosen color mixed with as little black, or white in dark mode, as the
limit needs. Store the chosen color or its preset id, never a derived role. A `fill` can be close to the surface, for
example white on white, so give a button a border in `control`.

`accentTint` mixes a share of 0.14 of the color into the surface. Pass `tintRatio` to both functions when the product
uses another share.

Run `checkAccentPresets` in a test over the colors the product offers. It returns each pair below its limit, with the
preset and the mode. A preset can also name one color per mode, as `color: { light: '#005fcc', dark: '#66aaff' }`.
`checkAccentRoles` does the same for roles you chose by hand.

```ts
expect(
  checkAccentPresets({
    presets: [{ id: 'blue', color: '#005fcc' }],
    surfaces: { light: ['#ffffff', '#f4f6f8'], dark: ['#111111', '#1c1f23'] },
  }),
).toEqual([]);
```

## Derive the colors of an Android switch

The knob of the native Android switch is wider than its track, so it lies on the track and on the card behind it. A knob
that you compare only with the track can disappear on the card. `deriveSwitchColors` takes the card and the colors you
want, and returns a track and a knob for each state:

```tsx
import { SwitchRow } from '@baukit/a11y-core/native';
import { deriveSwitchColors } from '@baukit/ui-tokens';

const colors = deriveSwitchColors({
  card: '#ffffff',
  on: '#1a237e',
  off: '#8e8e93',
  knob: '#ffffff',
});

<SwitchRow colors={colors} label={label} onChange={setValue} value={value} />;
```

`SwitchRow` makes the whole row one control of at least 44 points. For a `Switch` of your own, set `trackColor` to
`{ true: colors.on.track, false: colors.off.track }` and `thumbColor` to the knob of the current state.

In both states knob and card, knob and track, and track and card reach 3:1. A color that fits comes back unchanged. Any
other is mixed with as little black or white as needed, so the hue stays. A white knob on a white card always comes back
darker.

For some tracks no knob reaches 3:1 on both backgrounds. On a white card these are tracks with a luminance between 0.067
and 0.10, on a card of luminance 0.01 those between 0.30 and 0.49. Such a track comes back darker or lighter, whichever
is nearer, so render the returned track and not your own color.

The function throws a `RangeError` when the card allows no switch at all. That is so for a card with a luminance between
0.067 and 0.10 or between 0.30 and 0.40. Call it once per mode, and test it with the cards and accent colors of the
product.

## Check a semantic contrast matrix

`DEFAULT_SEMANTIC_CONTRAST_REQUIREMENTS` defines these role paths:

- `color.background.primary` and `color.background.elevated`
- `color.text.primary` and `color.text.muted`
- `color.border.primary` and `color.focus.ring`
- `color.action.primary`, `color.action.onPrimary`, `color.action.secondary`, and `color.action.onSecondary`
- `color.status.success`, `color.status.warning`, `color.status.danger`, and their `onSuccess`, `onWarning`, and `onDanger` foregrounds

Text and labeled foregrounds require 4.5:1. Borders and focus rings require
3:1 against both background roles. The checker tests every requirement in the
light and dark variants and returns every failure.

```ts
import {
  checkSemanticContrastMatrix,
  DEFAULT_SEMANTIC_CONTRAST_REQUIREMENTS,
} from '@baukit/ui-tokens';

const failures = checkSemanticContrastMatrix(tokens, [
  ...DEFAULT_SEMANTIC_CONTRAST_REQUIREMENTS,
  {
    foregroundRole: 'color.chart.label',
    backgroundRole: 'color.chart.background',
    minimumRatio: 4.5,
  },
]);
```

Pass a different list to replace the defaults. A missing role or a minimum
outside the possible WCAG range of 1 through 21 throws a descriptive error.

## Calculate vertical layout

Products supply every dimension and threshold. Both functions reject negative
or non-finite values.

```ts
import { getUsableContentHeight, isShortViewport } from '@baukit/ui-tokens';

getUsableContentHeight(720, 112, 128); // 480
isShortViewport(600, productLayout.shortViewportHeight); // true
```

## Compile

```ts
import { toCssVariables, toReactNative } from '@baukit/ui-tokens';

const css = toCssVariables(tokens);
const nativeModule = toReactNative(tokens);
```

`toCssVariables` emits sorted `--bk-*` declarations in `:root`, then dark color overrides under `[data-theme="dark"]`. `toReactNative` emits a sorted nested `tokens` constant with an inferred `Tokens` type. Accessibility declarations are build metadata and are omitted from generated runtime constants.

## Enforce tokens with `no-raw-color`

The design-token schema is only worth having if colors stay out of components.
`@baukit/ui-tokens/eslint` ships an ESLint flat-config plugin that reports CSS
colors written directly in application code.

```js
import uiTokens from '@baukit/ui-tokens/eslint';

export default [
  {
    plugins: { '@baukit/ui-tokens': uiTokens },
    rules: {
      '@baukit/ui-tokens/no-raw-color': [
        'error',
        { allowedFiles: ['src/theme/tokens.ts', 'src/theme/**'] },
      ],
    },
  },
];
```

`configs.recommended` turns the rule on with defaults when a product needs no
options:

```js
import { configs } from '@baukit/ui-tokens/eslint';

export default [configs.recommended];
```

The rule reports `#rgb`, `#rrggbb`, and `#rrggbbaa` hex values plus
`rgb()`, `rgba()`, `hsl()`, and `hsla()` anywhere they appear, in string and
template literals alike. CSS color keywords such as `crimson` are reported only
in a style-like position: a color-named property, a `StyleSheet.create` call, a
`style`, `color`, or `fill` JSX attribute, a `css` tagged template, or a
variable whose name ends in `style`, `theme`, `palette`, or `colors`. That
restriction keeps route names, test ids, and ordinary prose off the report.

Options:

| Option                      | Default                                          | Meaning                                                                                                                              |
| --------------------------- | ------------------------------------------------ | ------------------------------------------------------------------------------------------------------------------------------------ |
| `allowedFiles`              | `[]`                                             | Glob-like paths that may declare raw colors. `*` matches inside a path segment, `**` across segments. Put the token definition here. |
| `allowedValues`             | `transparent`, `currentColor`, `inherit`, `none` | Literals allowed everywhere. Entries add to the defaults.                                                                            |
| `additionalStyleProperties` | `[]`                                             | Extra property or attribute names treated as style-like.                                                                             |
| `reportKeywords`            | `true`                                           | Set to `false` to report only hex and functional notations.                                                                          |

## Boundaries

This package shares semantic values such as `color.background.primary`. It is deliberately not a
design system and not a cross-platform component library: DOM and React Native components,
interaction behavior, raw brand-palette decisions, and product themes all stay outside it.

`exampleTokens` demonstrates every group as a test fixture. It is not a Baukit visual language, and
copying it into a product as a starting palette is not what it is for.

The production entry point has no runtime dependencies. `eslint` is an optional peer dependency
reached only through the `/eslint` subpath, so importing the package never loads it.
