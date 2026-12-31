import { expect, test, type Page } from '@playwright/test';

import { scanWithAxe } from './qa';

const BAR = '<rect id="bar" x="0" y="0" width="200" height="60" fill="#1d4ed8" />';
const DEFS = `<defs>
  <linearGradient id="fade"><stop stop-color="#fff" /><stop offset="1" stop-color="#ccc" /></linearGradient>
  <pattern id="dots" width="4" height="4" patternUnits="userSpaceOnUse"><rect width="2" height="2" /></pattern>
  <mask id="mask"><rect width="200" height="60" fill="#888" /></mask>
</defs>`;

function label(attributes = '', content = 'Label'): string {
  return `<text id="label" x="20" y="35" fill="#111111" ${attributes}>${content}</text>`;
}

function chart(content: string, attributes = 'width="200" height="60"'): string {
  return `<svg id="chart" ${attributes}>${DEFS}${content}</svg>`;
}

interface Parts {
  readonly after?: string;
  readonly css?: string;
}

async function show(page: Page, body: string, { after = '', css = '' }: Parts = {}): Promise<void> {
  await page.setViewportSize({ width: 400, height: 400 });
  await page.setContent(`<!doctype html>
    <html lang="en">
      <meta name="viewport" content="width=device-width" />
      <title>Page with a chart</title>
      <style>
        body { margin: 0; color: #111111; background: #ffffff; font: 16px/24px sans-serif; }
        svg { display: block; }
        .striped { background: #ffffff; }
        .striped svg { position: relative; }
        .striped::before { content: ''; position: absolute; width: 60px; height: 60px; background: #1d4ed8; }
        ${css}
      </style>
      <main><h1 style="margin: 0; font-size: 20px; line-height: 40px">Page</h1>${body}</main>
      ${after}
    </html>`);
}

/** The findings of the scan, one line each. Findings of axe about contrast count too. */
async function findings(page: Page): Promise<string[]> {
  const { svgText, unmeasured, violations } = await scanWithAxe(page);
  return [
    ...svgText.map(({ reason, text }) => `${text}: ${reason}`),
    ...[...violations, ...unmeasured].flatMap(({ id, nodes }) =>
      nodes.map(({ target }) => `${id} ${target.join(' ')}`),
    ),
  ];
}

const halfBar = (color: string): string => `<rect width="40" height="60" fill="${color}" />`;
const line = (color: string): string =>
  `<path d="M0 31 H200" stroke="${color}" stroke-width="1" fill="none" />`;
const dot = (color: string): string => `<circle cx="42" cy="30" r="3" fill="${color}" />`;

/** WebKit finds text outside an SVG only where a box around the SVG has room for it. */
const outside = (text: string, color: string): string =>
  `<div style="padding-bottom: 40px">${chart(text, `width="200" height="20" style="overflow: visible; color: ${color}"`)}</div>`;

const ENLARGED = 'viewBox="0 0 200 60" width="300" height="90"';
const halfPixel = (padding: string, content: string): string =>
  `<div style="padding: ${padding}">${content}</div>`;

const PASSES: Record<string, string> = {
  'dark text on the page': chart(label()),
  'white text on a dark bar': chart(BAR + label('style="fill: #ffffff"')),
  'text on a bar without pointer events': chart(
    `<g style="pointer-events: none">${BAR}${label('style="fill: #ffffff"')}</g>`,
  ),
  'text in the current color': chart(label('style="fill: currentColor"')),
  'a color in oklch': chart(label('style="fill: oklch(0.3 0.1 250)"')),
  'gray text that the viewBox makes large': chart(
    label('style="fill: #888888"'),
    'viewBox="0 10 100 30" width="200" height="60"',
  ),
  'text on two shapes of one color': chart(
    `<rect width="45" height="60" fill="#1d4ed8" /><rect x="45" width="155" height="60" fill="#1d4ed8" />${label('style="fill: #ffffff"')}`,
  ),
  'dark text half on a light bar': chart(halfBar('#dbeafe') + label()),
  'dark text on a light line of one pixel': chart(line('#cccccc') + label()),
  'dark text on a light dot smaller than a letter': chart(dot('#dbeafe') + label()),
  'turned text beside a bar': chart(
    `<rect x="60" y="100" width="60" height="40" fill="#1d4ed8" /><text x="20" y="20" transform="rotate(45 20 20)" fill="#111111">Turned label</text>`,
    'width="200" height="160"',
  ),
  'text half a pixel lower': halfPixel('0.5px 0 0', chart(label(), ENLARGED)),
  'text half a pixel to the right': halfPixel('0 0 0 0.5px', chart(label(), ENLARGED)),
  'turned text half a pixel lower and to the right': halfPixel(
    '0.5px 0 0 0.5px',
    chart(
      '<text x="20" y="20" transform="rotate(45 20 20)" fill="#111111">Turned label</text>',
      'viewBox="0 0 200 160" width="300" height="240"',
    ),
  ),
  'lines of one text': chart(
    label('', '<tspan x="20">One</tspan><tspan x="20" dy="1em">Two</tspan>'),
  ),
  'text below a transparent hover area': chart(
    `${label()}<rect width="200" height="60" fill="transparent" />`,
  ),
  'text outside its SVG with another CSS color': outside(label(), '#eeeeee'),
  'low contrast that is not displayed': chart(label('style="fill: #dddddd; display: none"')),
  'low contrast that is hidden': chart(label('style="fill: #dddddd; visibility: hidden"')),
  'text without letters': chart(label('style="fill: #dddddd"', ' ')),
  'text on an opaque card over a gradient': `<div style="background: linear-gradient(red, blue)"><div style="background: #ffffff">${chart(label())}</div></div>`,
};

for (const [name, body] of Object.entries(PASSES)) {
  test(`${name} passes`, async ({ page }) => {
    await show(page, body);
    expect(await findings(page)).toEqual([]);
  });
}

const FAILS: Record<string, readonly [body: string, reason: RegExp]> = {
  'light text on the page': [
    chart(label('style="fill: #bbbbbb"')),
    /^Label: its contrast is 1\.91 and has to be 4\.5 \(#bbbbbb on #ffffff, 16\.0px\)$/u,
  ],
  'dark text on a dark bar': [chart(BAR + label()), /contrast is 2\.\d+ .* on #1d4ed8/u],
  'white text on a light bar without pointer events': [
    chart(
      `<rect width="200" height="60" fill="#eeeeee" pointer-events="none" />${label('style="fill: #ffffff; pointer-events: none"')}`,
    ),
    /contrast is 1\.\d+ .*#ffffff on #eeeeee/u,
  ],
  'light text outside its SVG with another CSS color': [
    outside(label('style="fill: #bbbbbb"'), '#111111'),
    /its contrast is 1\.91/u,
  ],
  'dark text half on a dark bar': [
    chart(halfBar('#1d4ed8') + label()),
    /contrast is 2\.\d+ .*#111111 on #1d4ed8, 16\.0px\), it lies over several colors: #1d4ed8, #ffffff$/u,
  ],
  'dark text on a dark line of one pixel': [
    chart(line('#1d4ed8') + label()),
    /#111111 on #1d4ed8, .* several colors: /u,
  ],
  'dark text on a dark dot smaller than a letter': [
    chart(dot('#1d4ed8') + label()),
    /#111111 on #1d4ed8, .* several colors: /u,
  ],
  'white text on the page and half on a dark bar': [
    chart(halfBar('#1d4ed8') + label('style="fill: #ffffff"')),
    /contrast is 1 .*#ffffff on #ffffff, .* several colors: /u,
  ],
  'text on a gradient': [
    chart(`<rect width="200" height="60" fill="url(#fade)" />${label()}`),
    /the fill of <rect> is no plain color: url/u,
  ],
  'text on a pattern': [
    chart(`<rect width="200" height="60" fill="url(#dots)" />${label()}`),
    /the fill of <rect> is no plain color: url/u,
  ],
  'text filled with a gradient': [
    chart(label('style="fill: url(#fade)"')),
    /the fill of <text id="label"> is no plain color: url/u,
  ],
  'text on an image': [
    chart(
      `<image width="200" height="60" href="data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='9' height='9'/%3E" />${label()}`,
    ),
    /<image> is no plain color/u,
  ],
  'text on a reused shape': [
    chart(`<use href="#bar" />${label()}`).replace('</defs>', `${BAR}</defs>`),
    /<use> is no plain color/u,
  ],
  'text on an HTML gradient': [
    `<div style="background: linear-gradient(#fff, #eee)">${chart(label())}</div>`,
    /<div> has a background image/u,
  ],
  'text on the border of a box': [
    `<div style="margin-top: 20px; border-top: 30px solid #1d4ed8"><div style="margin-top: -40px">${chart(label())}</div></div>`,
    /#111111 on #1d4ed8/u,
  ],
  'text on a box with a painted ::before': [
    `<div class="striped">${chart(label())}</div>`,
    /<div> has a painted ::before or ::after/u,
  ],
  'faded text': [chart(label('opacity="0.9"')), /<text id="label"> has an opacity of 0\.9/u],
  'text with a translucent fill': [
    chart(label('fill-opacity="0.9"')),
    /the fill of <text id="label"> is translucent/u,
  ],
  'text in a faded group': [
    chart(`<g id="group" opacity="0.5">${label()}</g>`),
    /<g id="group"> has an opacity of 0\.5/u,
  ],
  'text on a faded bar': [
    chart(`<rect id="bar" width="200" height="60" opacity="0.2" />${label()}`),
    /<rect id="bar"> has an opacity of 0\.2/u,
  ],
  'text on a bar with a translucent fill': [
    chart(`<rect id="bar" width="200" height="60" fill-opacity="0.2" />${label()}`),
    /the fill of <rect id="bar"> is translucent/u,
  ],
  'text with a filter around it': [
    `<div id="card" style="filter: invert(1)">${chart(label())}</div>`,
    /<div id="card"> has a filter/u,
  ],
  'text on a blended bar': [
    chart(
      `<rect width="200" height="60" fill="#eee" style="mix-blend-mode: multiply" />${label()}`,
    ),
    /<rect> has a mix-blend-mode/u,
  ],
  'text behind a mask': [
    chart(`<g id="group" mask="url(#mask)">${label()}</g>`),
    /<g id="group"> has a mask/u,
  ],
  'small gray text that the viewBox makes smaller': [
    chart(
      label('style="fill: #888888; font-size: 30px"'),
      'viewBox="0 0 400 120" width="200" height="60"',
    ),
    /contrast is 3\.54 and has to be 4\.5 .* 15\.0px/u,
  ],
  'text with an outline of another color': [
    chart(label('stroke="#ffffff" stroke-width="3"')),
    /its stroke has another color than its fill/u,
  ],
  'text under a shape': [chart(`${label()}${BAR}`), /<rect id="bar"> covers it/u],
  'text on other text': [
    chart(`<text x="22" y="37" fill="#111111">Other</text>${label()}`),
    /it overlaps the text "(?:Other|Label)"/u,
  ],
  'text wider than its scroll box': [
    `<div style="width: 30px; overflow: hidden">${chart(label())}</div>`,
    /it is cut off or out of reach/u,
  ],
  'one gray line of a text': [
    chart(label('', 'One <tspan x="20" dy="1em" fill="#bbbbbb">Two</tspan>')),
    /^Two: its contrast is 1\.91/u,
  ],
};

for (const [name, [body, reason]] of Object.entries(FAILS)) {
  test(`${name} fails`, async ({ page }) => {
    await show(page, body);
    const found = await findings(page);
    expect(found).not.toEqual([]);
    for (const finding of found) expect(finding).toMatch(reason);
  });
}

/** The lowest measured points lie half a pixel above the bottom of a letter. */
const LOWEST_POINT_PX = 0.5;
const EDGES = [
  { edge: 'bottom', size: 'height', transform: '' },
  { edge: 'right', size: 'width', transform: 'transform="rotate(-90 50 50)"' },
] as const;

for (const { edge, size, transform } of EDGES) {
  test(`a label with points exactly on the ${edge} edge of its SVG passes`, async ({ page }) => {
    await show(page, chart(`<text x="50" y="50" fill="#111111" ${transform}>Label</text>`));
    await page.locator('#chart').evaluate(
      (svg, { inset, side }) => {
        const text = svg.querySelector('text');
        if (text === null) throw new Error('the chart has no label');
        const { height, y } = text.getExtentOfChar(0);
        svg.setAttribute(side, String(y + height - inset));
      },
      { inset: LOWEST_POINT_PX, side: size },
    );
    expect(await findings(page)).toEqual([]);
  });
}

test('a label at half a pixel fails when a box cuts a whole pixel off it', async ({ page }) => {
  await show(
    page,
    `<div id="box" style="overflow: clip">${halfPixel('0.5px 0 0', chart(label()))}</div>`,
  );
  await page.locator('#box').evaluate((box) => {
    const text = box.querySelector('text');
    if (text === null) throw new Error('the chart has no label');
    const { height, y } = text.getExtentOfChar(0);
    box.style.height = `${String(y + height - 0.5)}px`;
  });
  expect(await findings(page)).toEqual(['Label: it is cut off or out of reach']);
});

const BELOW_THE_FOLD = '<div style="height: 1500px"></div>';

test('labels below the fold are measured and the page stays where it was', async ({ page }) => {
  await show(
    page,
    `${BELOW_THE_FOLD}<div id="box" style="width: 150px; overflow-x: auto" tabindex="0">
      ${chart(`${label('style="fill: #bbbbbb"')}<text x="700" y="35" fill="#111111">Far</text>`, 'width="800" height="60"')}
    </div>${BELOW_THE_FOLD}`,
    { css: 'html { scroll-behavior: smooth; }' },
  );
  expect(await findings(page)).toEqual([expect.stringMatching(/^Label: its contrast is 1\.91/u)]);
  expect(await page.evaluate(() => scrollY)).toBe(0);
  await expect(page.locator('#box')).toHaveJSProperty('scrollLeft', 0);
});

const MENU = `<div id="menu" style="position: fixed; inset: 0 auto auto 0; width: 300px; height: 300px; background: #ffffff">
  <div role="menu" aria-label="More"><div role="menuitem" tabindex="-1">Settings</div></div></div>`;

test('labels under an open menu are measured as with the menu closed', async ({ page }) => {
  await show(page, chart(label()), { after: MENU });
  expect(await findings(page)).toEqual([]);
  await show(page, chart(label('style="fill: #bbbbbb"')), { after: MENU });
  expect(await findings(page)).toEqual([expect.stringMatching(/^Label: its contrast is 1\.91/u)]);
  await expect(page.locator('#menu')).toHaveCSS('opacity', '1');
});

test('a label under a box that is no popup fails', async ({ page }) => {
  await show(page, chart(label()), { after: MENU.replace('role="menu"', 'role="group"') });
  expect(await findings(page)).toContain('Label: <div id="menu"> covers it');
});

test('low contrast behind a modal dialog of the browser needs no measurement', async ({ page }) => {
  await show(page, chart(label('style="fill: #bbbbbb"')), {
    after: `<dialog aria-label="Chart">${chart(label())}</dialog>`,
  });
  await page.locator('dialog').evaluate((dialog: HTMLDialogElement) => {
    dialog.showModal();
  });
  expect(await findings(page)).toEqual([]);
});

test('a chart in an open dialog is measured on the dialog', async ({ page }) => {
  const dialog = (fill: string): string =>
    `<div role="dialog" aria-label="Chart" style="position: fixed; top: 50%; left: 50%; transform: translate(-50%, -50%); background: #111827">${chart(label(`style="fill: ${fill}"`))}</div>`;
  await show(page, chart(label()), { after: dialog('#ffffff') });
  expect(await findings(page)).toEqual([]);
  await show(page, '', { after: dialog('#374151') });
  expect(await findings(page)).toEqual([expect.stringMatching(/#374151 on #111827/u)]);
});

test('labels are measured in the colors of the current look', async ({ page }) => {
  const css = `text { fill: #374151; } rect { fill: #dbeafe; }
    @media (prefers-color-scheme: dark) { body { background: #111827; color: #ffffff; } }`;
  await show(page, chart(label('')).replace('fill="#111111"', ''), { css });
  await page.emulateMedia({ colorScheme: 'light' });
  expect(await findings(page)).toEqual([]);
  await page.emulateMedia({ colorScheme: 'dark' });
  expect(await findings(page)).toEqual([expect.stringMatching(/#374151 on #111827/u)]);
});
