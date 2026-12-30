import type { Page } from '@playwright/test';

export interface SvgTextFailure {
  readonly target: string;
  readonly text: string;
  readonly reason: string;
}

export interface SvgTextScan {
  /** The targets that name text in an SVG, whether it passed or not. */
  readonly targets: ReadonlySet<string>;
  readonly failures: readonly SvgTextFailure[];
}

type Color = readonly [red: number, green: number, blue: number, alpha: number];

/** A plain opaque color, a reason why there is none, or nothing where nothing is painted. */
type Paint = Color | string | undefined;

interface Problem {
  readonly reason: string;
  readonly isCovered?: boolean;
  readonly isOutOfView?: boolean;
}

/** This and the other `...Tools` run in the page. Each adds its functions to those before it. */
function colorTools() {
  const context = document.createElement('canvas').getContext('2d', { willReadFrequently: true });
  const known = new Map<string, Color | undefined>();
  const read = (value: string): Color | undefined => {
    if (context === null || !CSS.supports('color', value)) return undefined;
    context.clearRect(0, 0, 1, 1);
    context.fillStyle = value;
    context.fillRect(0, 0, 1, 1);
    const [red = 0, green = 0, blue = 0, alpha = 0] = context.getImageData(0, 0, 1, 1).data;
    return [red, green, blue, alpha / 255];
  };
  const colorOf = (value: string): Color | undefined => {
    if (!known.has(value)) known.set(value, read(value));
    return known.get(value);
  };
  const hex = (color: Color): string =>
    `#${color
      .slice(0, 3)
      .map((channel) => channel.toString(16).padStart(2, '0'))
      .join('')}`;
  const luminance = (color: Color): number => {
    const [red = 0, green = 0, blue = 0] = color.map((channel) => {
      const share = channel / 255;
      return share <= 0.04045 ? share / 12.92 : ((share + 0.055) / 1.055) ** 2.4;
    });
    return 0.2126 * red + 0.7152 * green + 0.0722 * blue;
  };
  const contrast = (one: Color, other: Color): number => {
    const [dark = 0, light = 0] = [luminance(one), luminance(other)].sort((a, b) => a - b);
    return (light + 0.05) / (dark + 0.05);
  };
  return { colorOf, contrast, hex };
}

type ColorTools = ReturnType<typeof colorTools>;

function elementTools(tools: ColorTools) {
  const { colorOf } = tools;
  const styles = new Map<Element, CSSStyleDeclaration>();
  const styleOf = (element: Element): CSSStyleDeclaration => {
    const style = styles.get(element) ?? getComputedStyle(element);
    styles.set(element, style);
    return style;
  };
  const describe = (element: Element): string =>
    `<${element.localName}${element.id === '' ? '' : ` id="${element.id}"`}>`;
  const ownEffect = (element: Element): string | undefined => {
    const style = styleOf(element);
    const effect = Object.entries({
      filter: style.filter,
      'backdrop-filter': style.backdropFilter,
      'mix-blend-mode': style.mixBlendMode,
      mask: style.maskImage,
    }).find(([, value]) => !['', 'none', 'normal'].includes(value));
    if (effect !== undefined) return `${describe(element)} has a ${effect[0]}`;
    if (style.opacity !== '1') return `${describe(element)} has an opacity of ${style.opacity}`;
    return undefined;
  };
  const effects = new Map<Element, string | undefined>();
  const effectOn = (element: Element | null): string | undefined => {
    if (element === null) return undefined;
    if (!effects.has(element)) {
      effects.set(element, ownEffect(element) ?? effectOn(element.parentElement));
    }
    return effects.get(element);
  };
  const isTransparent = (element: Element | null): boolean =>
    element !== null && (styleOf(element).opacity === '0' || isTransparent(element.parentElement));
  const solid = (element: Element, part: string, value: string, opacity = '1'): Paint => {
    const color = colorOf(value);
    const what = `the ${part} of ${describe(element)}`;
    if (color === undefined) return `${what} is no plain color: ${value}`;
    if (color[3] === 0 || opacity === '0') return undefined;
    return color[3] < 1 || opacity !== '1' ? `${what} is translucent` : color;
  };
  const paintOf = (element: Element, part: 'fill' | 'stroke'): Paint => {
    const style = styleOf(element);
    const value = style[part];
    if (value === 'none') return undefined;
    if (part === 'stroke' && Number.parseFloat(style.strokeWidth) === 0) return undefined;
    const color = value.toLowerCase() === 'currentcolor' ? style.color : value;
    return solid(element, part, color, part === 'fill' ? style.fillOpacity : style.strokeOpacity);
  };
  return { ...tools, describe, effectOn, isTransparent, paintOf, solid, styleOf };
}

type ElementTools = ReturnType<typeof elementTools>;

function paintTools(tools: ElementTools) {
  const { colorOf, describe, effectOn, isTransparent, paintOf, solid, styleOf } = tools;
  const PICTURES = 'img, picture, video, canvas, iframe, object, embed, image, foreignObject, use';
  const shapePaint = (shape: SVGGeometryElement, at: DOMPoint): Paint => {
    const matrix = shape.getScreenCTM();
    if (matrix === null) return `the place of ${describe(shape)} is unknown`;
    const point = at.matrixTransform(matrix.inverse());
    const fill = shape.isPointInFill(point) ? paintOf(shape, 'fill') : undefined;
    const stroke = shape.isPointInStroke(point) ? paintOf(shape, 'stroke') : undefined;
    return styleOf(shape).paintOrder.startsWith('stroke') ? (fill ?? stroke) : (stroke ?? fill);
  };
  const borderAt = (element: Element, at: DOMPoint): Paint => {
    const style = styleOf(element);
    const box = element.getBoundingClientRect();
    const sides = [
      [at.y - box.top, style.borderTopWidth, style.borderTopColor],
      [box.bottom - at.y, style.borderBottomWidth, style.borderBottomColor],
      [at.x - box.left, style.borderLeftWidth, style.borderLeftColor],
      [box.right - at.x, style.borderRightWidth, style.borderRightColor],
    ] as const;
    const border = sides.find(
      ([distance, width]) => distance >= 0 && distance < Number.parseFloat(width),
    );
    return border === undefined ? undefined : solid(element, 'border', border[2]);
  };
  const pseudos = new Map<Element, boolean>();
  const hasPaintedPseudo = (element: Element): boolean =>
    ['::before', '::after'].some((pseudo) => {
      const style = getComputedStyle(element, pseudo);
      if (['none', 'normal'].includes(style.content)) return false;
      return style.backgroundImage !== 'none' || colorOf(style.backgroundColor)?.[3] !== 0;
    });
  const boxPaint = (element: Element, at: DOMPoint): Paint => {
    const { backgroundColor, backgroundImage } = styleOf(element);
    if (backgroundImage !== 'none') return `${describe(element)} has a background image`;
    if (!pseudos.has(element)) pseudos.set(element, hasPaintedPseudo(element));
    if (pseudos.get(element) === true)
      return `${describe(element)} has a painted ::before or ::after`;
    return borderAt(element, at) ?? solid(element, 'background', backgroundColor);
  };
  const ownPaint = (element: Element, at: DOMPoint): Paint => {
    if (element.shadowRoot !== null) return `${describe(element)} has a shadow root`;
    if (element.matches(PICTURES)) return `${describe(element)} is no plain color`;
    if (element instanceof SVGGeometryElement) return shapePaint(element, at);
    if (element instanceof SVGElement && element.parentElement instanceof SVGElement) {
      return undefined;
    }
    return boxPaint(element, at);
  };
  const paintAt = (element: Element, at: DOMPoint): Paint => {
    const paint = isTransparent(element) ? undefined : ownPaint(element, at);
    return paint === undefined ? undefined : (effectOn(element) ?? paint);
  };
  return { ...tools, paintAt };
}

type PaintTools = ReturnType<typeof paintTools>;

function pointTools(tools: PaintTools) {
  const LINE_GAP_PX = 4;
  const EDGE_INSET_PX = 0.5;
  /**
   * WebKit looks for text at whole pixels, up to half a pixel beside the painted text in each direction.
   * Turned text is then up to 0.73 px off. Less than 1 px, so that a cut of a whole pixel is still found.
   */
  const ROUNDED_INSET_PX = 0.75;
  const steps = (length: number, gap: number, insetPx: number): number[] => {
    const count = Math.max(1, Math.ceil((length - 2 * EDGE_INSET_PX) / gap));
    const inset = Math.min(insetPx, length / 2);
    const inner = length - 2 * inset;
    return Array.from(
      { length: count + 1 },
      (_, step) => (inset + (inner * step) / count) / length,
    );
  };
  /** Crossing lines of points over each glyph, so that a line of one pixel can't slip through. */
  const pointsAt = (
    insetPx: number,
    text: SVGTextContentElement,
    matrix: DOMMatrix,
  ): readonly DOMPoint[] =>
    Array.from({ length: text.getNumberOfChars() }, (_, index) => text.getExtentOfChar(index))
      .filter(({ height, width }) => height > 0 && width > 0)
      .flatMap((cell) => {
        const width = cell.width * Math.hypot(matrix.a, matrix.b);
        const height = cell.height * Math.hypot(matrix.c, matrix.d);
        const cross = (columnGap: number, rowGap: number): DOMPoint[] =>
          steps(width, columnGap, insetPx).flatMap((x) =>
            steps(height, rowGap, insetPx).map((y) =>
              new DOMPoint(cell.x + x * cell.width, cell.y + y * cell.height).matrixTransform(
                matrix,
              ),
            ),
          );
        return [...cross(1, LINE_GAP_PX), ...cross(LINE_GAP_PX, 1)];
      });
  /** Each point with one a little further inside, for when a browser rounds the text away from the first. */
  const pointsOf = (
    text: SVGTextContentElement,
    matrix: DOMMatrix,
  ): readonly (readonly DOMPoint[])[] => {
    const inside = pointsAt(ROUNDED_INSET_PX, text, matrix);
    return pointsAt(EDGE_INSET_PX, text, matrix).map((point, index) => [
      point,
      ...inside.slice(index, index + 1),
    ]);
  };
  const outermostSvg = (element: SVGElement): SVGElement =>
    element.ownerSVGElement === null ? element : outermostSvg(element.ownerSVGElement);
  /** Whether the edge of the SVG cuts off this point, so that no letter shows there. */
  const isCutByImage = (text: SVGTextContentElement, { x, y }: DOMPoint): boolean => {
    if (x < 0 || y < 0 || x >= innerWidth || y >= innerHeight) return false;
    const image = outermostSvg(text).getBoundingClientRect();
    return x < image.left || x >= image.right || y < image.top || y >= image.bottom;
  };
  return { ...tools, isCutByImage, pointsOf };
}

type PointTools = ReturnType<typeof pointTools>;

function backgroundTools(tools: PointTools) {
  const { describe, hex, isCutByImage, isTransparent, paintAt, pointsOf } = tools;
  const CUT_OFF: Problem = { reason: 'it is cut off or out of reach', isOutOfView: true };
  const contentOf = (element: Element): string => element.textContent.replace(/\s+/gu, ' ').trim();
  /** Glyph cells of neighboring lines overlap a little. Text collides when it reaches a middle. */
  const collides = (text: Element, other: Element): boolean => {
    const one = text.getBoundingClientRect();
    const two = other.getBoundingClientRect();
    const reaches = (from: DOMRect, to: DOMRect): boolean => {
      const middle = (to.top + to.bottom) / 2;
      return from.top <= middle && middle <= from.bottom;
    };
    return reaches(one, two) || reaches(two, one);
  };
  const backgroundAt = (
    text: SVGTextContentElement,
    stack: readonly Element[],
    at: DOMPoint,
  ): Color | Problem => {
    const place = stack.findIndex((element) => text.contains(element));
    for (const [index, element] of stack.entries()) {
      if (text.contains(element)) continue;
      if (element instanceof SVGTextContentElement) {
        const isApart =
          element.contains(text) || isTransparent(element) || !collides(text, element);
        if (isApart) continue;
        return { reason: `it overlaps the text "${contentOf(element)}"` };
      }
      const paint = paintAt(element, at);
      if (paint === undefined) continue;
      if (index < place) return { reason: `${describe(element)} covers it`, isCovered: true };
      return typeof paint === 'string' ? { reason: paint } : paint;
    }
    return { reason: 'nothing behind it has a background color' };
  };
  const backgroundsOf = (
    text: SVGTextContentElement,
    matrix: DOMMatrix,
  ): readonly Color[] | Problem => {
    const points = pointsOf(text, matrix);
    const found = new Map<string, Color>();
    let visible = 0;
    for (const places of points) {
      const reached = places
        .map((point) => ({ point, stack: document.elementsFromPoint(point.x, point.y) }))
        .find(({ stack }) => stack.some((element) => text.contains(element)));
      if (reached === undefined) {
        if (places.some((point) => isCutByImage(text, point))) continue;
        return CUT_OFF;
      }
      const { point, stack } = reached;
      visible += 1;
      const canvas = [document.documentElement, document.body].filter(
        (element) => !stack.includes(element),
      );
      const background = backgroundAt(text, [...stack, ...canvas], point);
      if ('reason' in background) return background;
      found.set(hex(background), background);
    }
    return visible * 2 < points.length ? CUT_OFF : [...found.values()];
  };
  return { ...tools, backgroundsOf, contentOf };
}

type BackgroundTools = ReturnType<typeof backgroundTools>;

function textTools(tools: BackgroundTools) {
  const { backgroundsOf, contentOf, contrast, effectOn, hex, paintOf, styleOf } = tools;
  const LARGE_TEXT_PX = 24;
  const LARGE_BOLD_TEXT_PX = 18.66;
  const BOLD = 700;
  const colorOfText = (text: SVGTextContentElement): Color | Problem => {
    const effect = effectOn(text);
    if (effect !== undefined) return { reason: effect };
    const color = paintOf(text, 'fill') ?? 'it has no fill';
    if (typeof color === 'string') return { reason: color };
    const outline = paintOf(text, 'stroke') ?? color;
    if (typeof outline === 'string' || hex(outline) !== hex(color)) {
      return { reason: 'its stroke has another color than its fill' };
    }
    if (styleOf(text).textShadow !== 'none') return { reason: 'it has a text shadow' };
    return color;
  };
  const isTurnedByLetter = (text: SVGTextContentElement): boolean =>
    Array.from({ length: text.getNumberOfChars() }, (_, index) =>
      text.getRotationOfChar(index),
    ).some((angle) => angle !== 0);
  const problemOf = (text: SVGTextContentElement): Problem | undefined => {
    const color = colorOfText(text);
    if ('reason' in color) return color;
    if (isTurnedByLetter(text)) return { reason: 'its letters are turned one by one' };
    const matrix = text.getScreenCTM();
    if (matrix === null) return { reason: 'its place is unknown' };
    const backgrounds = backgroundsOf(text, matrix);
    if ('reason' in backgrounds) return backgrounds;
    const [worst] = backgrounds
      .map((background) => ({ background, ratio: contrast(color, background) }))
      .sort((one, two) => one.ratio - two.ratio);
    if (worst === undefined) return { reason: 'it has no letters to measure' };
    const { fontSize, fontWeight } = styleOf(text);
    const scale = Math.min(Math.hypot(matrix.a, matrix.b), Math.hypot(matrix.c, matrix.d));
    const size = Number.parseFloat(fontSize) * scale;
    const isBold = Number(fontWeight) >= BOLD;
    const needed = size >= (isBold ? LARGE_BOLD_TEXT_PX : LARGE_TEXT_PX) ? 3 : 4.5;
    if (worst.ratio >= needed) return undefined;
    const shown = String(Math.floor(worst.ratio * 100) / 100);
    const pair = `${hex(color)} on ${hex(worst.background)}, ${size.toFixed(1)}px`;
    const low = `its contrast is ${shown} and has to be ${String(needed)} (${pair})`;
    if (backgrounds.length === 1) return { reason: low };
    return { reason: `${low}, it lies over several colors: ${backgrounds.map(hex).join(', ')}` };
  };
  const modal = [...document.querySelectorAll('dialog:modal')].at(-1);
  const needsContrast = (text: SVGTextContentElement): boolean =>
    contentOf(text) !== '' &&
    text.getClientRects().length > 0 &&
    styleOf(text).visibility === 'visible' &&
    (modal === undefined || modal.contains(text));
  return { contentOf, needsContrast, problemOf };
}

type TextTools = ReturnType<typeof textTools>;

interface Measurement {
  readonly target: string;
  readonly text: string;
  readonly problem: Problem | undefined;
}

/** Runs in one task of the page, which therefore never sees the scrolling or the style sheet. */
function measureTargets({
  targets,
  tools: { contentOf, needsContrast, problemOf },
}: {
  readonly targets: readonly string[];
  readonly tools: TextTools;
}): Measurement[] {
  const withParents = (element: Element | null): Element[] =>
    element === null ? [] : [element, ...withParents(element.parentElement)];
  const problemInView = (text: SVGTextContentElement): Problem | undefined => {
    const problem = problemOf(text);
    if (problem?.isCovered !== true && problem?.isOutOfView !== true) return problem;
    const places = withParents(text).map((element) => ({
      element,
      left: element.scrollLeft,
      top: element.scrollTop,
    }));
    text.scrollIntoView({ behavior: 'instant', block: 'center', inline: 'center' });
    try {
      return problemOf(text);
    } finally {
      for (const { element, left, top } of places) {
        if (element.scrollLeft === left && element.scrollTop === top) continue;
        element.scrollTo({ behavior: 'instant', left, top });
      }
    }
  };
  const reachable = new CSSStyleSheet();
  reachable.replaceSync('* { pointer-events: auto !important; }');
  document.adoptedStyleSheets.push(reachable);
  try {
    return targets.flatMap((target) => {
      const text = document.querySelector(target);
      if (!(text instanceof SVGTextContentElement)) return [];
      const problem = needsContrast(text) ? problemInView(text) : undefined;
      return [{ target, text: contentOf(text), problem }];
    });
  } finally {
    document.adoptedStyleSheets = document.adoptedStyleSheets.filter((each) => each !== reachable);
  }
}

async function measure(page: Page, targets: readonly string[]): Promise<Measurement[]> {
  const colors = await page.evaluateHandle(colorTools);
  const elements = await page.evaluateHandle(elementTools, colors);
  const paints = await page.evaluateHandle(paintTools, elements);
  const points = await page.evaluateHandle(pointTools, paints);
  const backgrounds = await page.evaluateHandle(backgroundTools, points);
  const tools = await page.evaluateHandle(textTools, backgrounds);
  return page.evaluate(measureTargets, { targets, tools });
}

/**
 * Measures the contrast of the text in SVG images, which axe leaves open. Text fails with a reason
 * when its contrast is too low or can't be known. Over several plain colors the lowest one counts. `withoutPopups` runs an action while
 * the open popups are transparent, for the text that they cover.
 */
export async function measureSvgText(
  page: Page,
  targets: readonly string[],
  withoutPopups: <T>(action: () => Promise<T>) => Promise<T>,
): Promise<SvgTextScan> {
  const measured = await measure(page, targets);
  const covered = measured
    .filter(({ problem }) => problem?.isCovered === true)
    .map(({ target }) => target);
  const uncovered = covered.length === 0 ? [] : await withoutPopups(() => measure(page, covered));
  const final = [...measured.filter(({ target }) => !covered.includes(target)), ...uncovered];
  return {
    targets: new Set(measured.map(({ target }) => target)),
    failures: final.flatMap(({ problem, target, text }) =>
      problem === undefined ? [] : [{ target, text, reason: problem.reason }],
    ),
  };
}
