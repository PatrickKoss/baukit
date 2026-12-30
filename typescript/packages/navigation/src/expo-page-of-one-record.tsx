import { Fragment, useLayoutEffect, useState, type ReactElement, type ReactNode } from 'react';

interface PageProps {
  readonly route: { readonly name: string; readonly params?: object | undefined };
  readonly children: ReactNode;
}

const PATH_PARAMETER = /\[(?:\.{3})?([^\]]+)\]/g;

/** The path parameters of a route. Two routes with the same name and this value show the same record. */
export function recordOf({ name, params }: PageProps['route']): string {
  const values = new Map<string, unknown>(Object.entries(params ?? {}));
  return JSON.stringify(
    [...name.matchAll(PATH_PARAMETER)].map(([, parameter = '']) =>
      [values.get(parameter)].flat().map(String),
    ),
  );
}

/** Stands in for the page while the last one closes, and reports when that has happened. */
function ClosingPage({ onClosed }: { readonly onClosed: () => void }): null {
  useLayoutEffect(onClosed, [onClosed]);
  return null;
}

/**
 * React Navigation clears the header options of a page in a passive effect after the page has
 * closed. A next page that mounts in the same commit has set its title by then and would lose it.
 * So the last page closes in a commit of its own. The next one follows before the screen paints.
 */
function PageOfOneRecord({ route, children }: PageProps): ReactElement {
  const record = recordOf(route);
  const [openRecord, setOpenRecord] = useState(record);
  if (openRecord === record) return <Fragment key={record}>{children}</Fragment>;
  return (
    <ClosingPage
      key="closing"
      onClosed={() => {
        setOpenRecord(record);
      }}
    />
  );
}

/**
 * The `screenLayout` of a navigator with pages such as `items/[id]`. Expo Router can keep a page open
 * and only swap its parameters, for example when a link opens another item in a section of the tabs.
 * This starts the page anew when its path names another record, so nothing that somebody typed for
 * the last one stays. The page keeps its state when only the query changes.
 */
export function pageOfOneRecord(props: PageProps): ReactElement {
  return <PageOfOneRecord {...props} />;
}
