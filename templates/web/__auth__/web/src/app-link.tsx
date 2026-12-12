import type { ReactElement, ReactNode } from 'react';
import { isNavigationClick } from '@baukit/navigation/web';

import type { AppRoute } from './routes';

/** A link to a page of this app. It changes the address without loading the document again. */
export function AppLink({
  href,
  className,
  children,
}: {
  readonly href: AppRoute;
  readonly className?: string;
  readonly children: ReactNode;
}): ReactElement {
  return (
    <a
      className={className}
      href={href}
      onClick={(event) => {
        if (!isNavigationClick(event)) return;
        event.preventDefault();
        window.history.pushState(null, '', href);
        window.dispatchEvent(new PopStateEvent('popstate'));
      }}
    >
      {children}
    </a>
  );
}
