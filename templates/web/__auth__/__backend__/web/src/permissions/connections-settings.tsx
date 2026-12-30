import type { ReactElement } from 'react';

import { activityCopy } from '../activity/copy';
import { AppLink } from '../app-link';
import { useTexts } from './texts';

/** The ways from the settings to the pages about assistants and API tokens and about the activity. */
export function ConnectionsSettings(): ReactElement {
  const { copy, language } = useTexts();
  const { settings } = copy;
  const { settings: activity } = activityCopy[language];
  return (
    <>
      <p className="muted">{settings.text}</p>
      <AppLink className="text-link" href="/settings/permissions">
        {settings.link}
      </AppLink>
      <p className="muted">{activity.text}</p>
      <AppLink className="text-link" href="/settings/activity">
        {activity.link}
      </AppLink>
    </>
  );
}
