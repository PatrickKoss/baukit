import type { ReactElement } from 'react';

import { AppLink } from '../app-link';
import { useTexts } from './texts';

/** The way from the settings to the page about assistants and API tokens. */
export function ConnectionsSettings(): ReactElement {
  const { settings } = useTexts().copy;
  return (
    <>
      <p className="muted">{settings.text}</p>
      <AppLink className="text-link" href="/settings/permissions">
        {settings.link}
      </AppLink>
    </>
  );
}
