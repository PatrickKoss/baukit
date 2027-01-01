const MAX_TAB_STOPS = 60;
const LOOKS = [
  { colorScheme: 'light', forcedColors: 'none' },
  { colorScheme: 'dark', forcedColors: 'none' },
  { colorScheme: 'light', forcedColors: 'active' },
];
const NO_TRANSITIONS = '*, *::before, *::after { transition: none !important; }';

/** What is wrong with the focus rings of the controls, each with the rings it shows. */
export function focusRingProblems(controls, forcedColors) {
  const problems = [];
  for (const { name, rings } of controls) {
    if (forcedColors) {
      if (rings.length === 0) problems.push(`${name}: no focus ring in forced colors`);
    } else if (rings.length > 1) {
      problems.push(`${name}: ${rings.length} focus rings, ${rings.join(' and ')}`);
    }
  }
  return problems;
}

/**
 * The rings on the page. An outline and a shadow of the theme on one element are one ring. The
 * browser's own ring has the outline style `auto` and ignores a transparent color.
 */
function ringsOnPage() {
  const isTransparent = (color) => /^rgba\(.*,\s*0\)|\/\s*0\)/u.test(color);
  const isShadowVisible = (shadow) => {
    const lengths = shadow.replace(/[a-z-]+\([^)]*\)/u, '').match(/-?[\d.]+(?=px)/gu) ?? [];
    return !isTransparent(shadow) && lengths.some((length) => Number(length) !== 0);
  };
  const outlineOf = ({ outlineStyle, outlineWidth, outlineColor }) => {
    if (outlineStyle === 'none' || Number.parseFloat(outlineWidth) === 0) return '';
    if (outlineStyle === 'auto') return 'auto';
    return isTransparent(outlineColor) ? '' : `${outlineWidth} ${outlineColor}`;
  };
  const shadowOf = ({ boxShadow }) =>
    boxShadow.split(/,(?![^(]*\))/u).some(isShadowVisible) ? boxShadow : '';
  const rings = [];
  for (const [index, element] of [...document.querySelectorAll('body *')].entries()) {
    for (const pseudo of ['', '::before', '::after']) {
      const style = getComputedStyle(element, pseudo);
      if (pseudo && style.content === 'none') continue;
      const name = `${element.localName}${element.id ? `#${element.id}` : ''}${pseudo}`;
      const add = (kind, look) => rings.push({ key: `${index}${pseudo} ${look}`, kind, name });
      const outline = outlineOf(style);
      const shadow = shadowOf(style);
      if (outline === 'auto') add("the browser's", outline);
      if (shadow || (outline && outline !== 'auto')) add("the theme's", `${outline} ${shadow}`);
    }
  }
  return rings;
}

/** Autofocus arrives with a frame, so a blur before the next one would come too early. */
async function leaveAutofocus() {
  await new Promise((resolve) => {
    requestAnimationFrame(() => requestAnimationFrame(resolve));
  });
  document.activeElement?.blur();
}

function nextTabStop() {
  const element = document.activeElement;
  if (!element || element === document.body) return null;
  globalThis.baukitTabStops ??= new Set();
  const seen = globalThis.baukitTabStops.has(element);
  globalThis.baukitTabStops.add(element);
  const name = element.id || element.getAttribute('name') || element.textContent.trim();
  return { name: `${element.localName} ${name || element.type}`, seen };
}

function controlsWithoutTabStop() {
  return [...document.querySelectorAll('a, button, input, select, textarea, [tabindex]')]
    .filter((element) => element.tabIndex >= 0 && !element.disabled && element.type !== 'radio')
    .filter((element) => element.checkVisibility({ visibilityProperty: true }))
    .filter((element) => !globalThis.baukitTabStops?.has(element))
    .map((element) => element.outerHTML);
}

/** Every control that the Tab key reaches on the open page, with the rings that its focus adds. */
async function focusRings(page) {
  await page.addStyleTag({ content: NO_TRANSITIONS });
  await page.evaluate(leaveAutofocus);
  const before = new Set((await page.evaluate(ringsOnPage)).map(({ key }) => key));
  const controls = [];
  for (let presses = 0; presses < MAX_TAB_STOPS; presses += 1) {
    await page.keyboard.press('Tab');
    const stop = await page.evaluate(nextTabStop);
    if (stop?.seen) break;
    if (!stop) continue;
    const rings = (await page.evaluate(ringsOnPage)).filter(({ key }) => !before.has(key));
    controls.push({ name: stop.name, rings: rings.map(({ kind, name }) => `${kind} on ${name}`) });
  }
  const missed = await page.evaluate(controlsWithoutTabStop);
  if (missed.length > 0) throw new Error(`The Tab key does not reach ${missed.join(', ')}`);
  return controls;
}

/**
 * The problems of each form in light, dark and forced colors. `openForm` loads the form's page.
 * Only Chromium replaces the colors of a page when `forcedColors` is active.
 */
export async function focusRingProblemsInEachLook(page, forms, openForm) {
  const problems = [];
  const isChromium = page.context().browser().browserType().name() === 'chromium';
  for (const look of LOOKS) {
    const forcedColors = look.forcedColors === 'active';
    if (forcedColors && !isChromium) continue;
    await page.emulateMedia({ ...look, reducedMotion: 'reduce' });
    for (const form of forms) {
      await openForm(form);
      const found = focusRingProblems(await focusRings(page), forcedColors);
      problems.push(...found.map((problem) => `${form}, ${look.colorScheme}: ${problem}`));
    }
  }
  return problems;
}
