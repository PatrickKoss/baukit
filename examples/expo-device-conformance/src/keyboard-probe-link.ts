const PROBE_LINK = /^baukit-conformance:\/\/keyboard\/(\w+)\/(on|off)$/;
const LAYOUTS = ['page', 'modal', 'dialog', 'middle', 'group', 'list'] as const;

export type ProbeLayout = (typeof LAYOUTS)[number];

export interface ProbeSettings {
  readonly layout: ProbeLayout;
  readonly wrapped: boolean;
}

/** Reads `baukit-conformance://keyboard/<layout>/<on|off>`. Any other link gives null. */
export function parseProbeLink(url: string | null): ProbeSettings | null {
  const match = PROBE_LINK.exec(url ?? '');
  const layout = LAYOUTS.find((name) => name === match?.[1]);
  return layout === undefined ? null : { layout, wrapped: match?.[2] === 'on' };
}
