/** The smallest width and height of a control in dp. */
export const MINIMUM_TAP_SIZE = 44;
/** Browsers place boxes on fractions of a pixel. */
const ROUNDING = 0.5;

const round = (value) => Math.round(value * 10) / 10;
const nameOf = ({ role, name }) => `${role} "${name}"`;

/** WCAG 2.5.8 lets a link inside a running sentence have the height of its line. */
function isLinkInSentence({ role, display, hasTextBeside }) {
  return role === 'link' && display === 'inline' && hasTextBeside;
}

function intersection(first, second) {
  return {
    left: Math.max(first.left, second.left),
    top: Math.max(first.top, second.top),
    right: Math.min(first.right, second.right),
    bottom: Math.min(first.bottom, second.bottom),
  };
}

const widthOf = ({ left, right }) => right - left;
const heightOf = ({ top, bottom }) => bottom - top;

/** The part of `control` beside `other`, without what a scroll area of its own hides. */
function shownBeside(control, other, clips) {
  return control.clips
    .filter((clip) => !other.clips.includes(clip))
    .reduce((box, clip) => intersection(box, clips[clip]), control.box);
}

function tooSmall(control) {
  const width = widthOf(control.box);
  const height = heightOf(control.box);
  if (isLinkInSentence(control)) return [];
  if (Math.min(width, height) >= MINIMUM_TAP_SIZE - ROUNDING) return [];
  return [
    `${nameOf(control)} is ${round(width)} x ${round(height)}, ` +
      `smaller than ${MINIMUM_TAP_SIZE} x ${MINIMUM_TAP_SIZE}`,
  ];
}

function overlapping(first, second, clips) {
  const shared = intersection(shownBeside(first, second, clips), shownBeside(second, first, clips));
  const width = widthOf(shared);
  const height = heightOf(shared);
  if (Math.min(width, height) <= ROUNDING) return [];
  return [`${nameOf(first)} and ${nameOf(second)} overlap by ${round(width)} x ${round(height)}`];
}

/** What is wrong with the size and the place of the controls that `readControls` found. */
export function tapAreaProblems({ controls, clips }) {
  return controls.flatMap((control, index) => [
    ...tooSmall(control),
    ...controls.slice(index + 1).flatMap((other) => overlapping(control, other, clips)),
  ]);
}
