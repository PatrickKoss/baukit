import { useEffect, useState, type ReactElement, type ReactNode } from 'react';
import { useIsFocused, useRouter } from 'expo-router';
import { pageOfOneRecord } from '@baukit/navigation/expo-router';

import { useAuth } from './auth';
import { useAccountGuard } from './next-account';

/** This page shows the result of the deletion after the account has ended. */
const STAYS_OPEN = 'delete-profile';

interface PageProps {
  readonly route: { readonly name: string; readonly params?: object | undefined };
  readonly children: ReactNode;
}

/**
 * Closes a page with parameters, such as an invitation with a code, when the session that saw it
 * ends or another account follows. The route guard leaves such a page open if it works signed out.
 * The page is gone in the first render of the next account, so it sends no request for that account.
 */
function PageOfOneAccount({ route, children }: PageProps): ReactElement | null {
  const { subject } = useAuth();
  const router = useRouter();
  const isFocused = useIsFocused();
  const guardIsOpen = useAccountGuard(subject);
  const [owner, setOwner] = useState(subject);
  if (owner === undefined && subject !== undefined) setOwner(subject);
  const isPersonal = route.name !== STAYS_OPEN && Object.keys(route.params ?? {}).length > 0;
  const isClosed = isPersonal && owner !== undefined && owner !== subject;
  useEffect(() => {
    if (!isClosed || !isFocused) return;
    if (subject === undefined) {
      router.replace({ pathname: '/sign-in', params: { returnTo: '/' } });
    } else if (guardIsOpen) {
      router.replace('/');
    }
  }, [guardIsOpen, isClosed, isFocused, router, subject]);
  return isClosed ? null : <>{children}</>;
}

/**
 * For a page of the root layout that keeps its state when its path changes, such as `setup/[step]`.
 * It still closes the page when the session ends.
 */
export function flowOfOneAccount(props: PageProps): ReactElement {
  return <PageOfOneAccount {...props} />;
}

/**
 * The `screenLayout` of the root layout. It also starts a page anew when its path names another
 * record. The new page belongs to the account that opened it, not to the owner of the last one.
 */
export function pageOfOneAccount(props: PageProps): ReactElement {
  return pageOfOneRecord({ ...props, children: flowOfOneAccount(props) });
}
