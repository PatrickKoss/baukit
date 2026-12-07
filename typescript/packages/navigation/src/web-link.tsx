import type { ComponentPropsWithRef, MouseEvent, ReactNode } from 'react';

export interface NavigationIconState {
  readonly active: boolean;
  readonly size: number;
}
export type NavigationIcon = (state: NavigationIconState) => ReactNode;
export type NavigationLinkProps<Route extends string> = ComponentPropsWithRef<'a'> & {
  readonly href: Route;
  readonly replace?: boolean;
};
export type NavigationLinkRenderer<Route extends string> = (
  props: NavigationLinkProps<Route>,
) => ReactNode;
export type Navigate<Route extends string> = (
  href: Route,
  event: MouseEvent<HTMLAnchorElement>,
  options?: { readonly replace: boolean },
) => void;

export function isNavigationClick(event: MouseEvent<HTMLAnchorElement>): boolean {
  return (
    !event.defaultPrevented &&
    event.button === 0 &&
    !event.metaKey &&
    !event.ctrlKey &&
    !event.shiftKey &&
    !event.altKey
  );
}

export function follow<Route extends string>(
  href: Route,
  event: MouseEvent<HTMLAnchorElement>,
  onNavigate?: Navigate<Route>,
): void {
  if (!isNavigationClick(event) || onNavigate === undefined) return;
  event.preventDefault();
  onNavigate(href, event);
}

export function Link<Route extends string>({
  renderLink,
  replace,
  children,
  ...props
}: NavigationLinkProps<Route> & {
  readonly renderLink: NavigationLinkRenderer<Route> | undefined;
}): ReactNode {
  if (renderLink !== undefined) {
    const linkProps = { ...props, children };
    return renderLink(replace === undefined ? linkProps : { ...linkProps, replace });
  }
  return <a {...props}>{children}</a>;
}
