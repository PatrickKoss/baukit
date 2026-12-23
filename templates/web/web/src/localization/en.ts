export const englishCatalog = {
  navigation: {
    primary: 'Primary',
    collapse: 'Collapse navigation',
    expand: 'Expand navigation',
    close: 'Close menu',
    home: 'Home',
    today: 'Today',
    workspace: 'Workspace',
    items: 'Items',
    privacy: 'Privacy',
  },
  status: {
    unavailable: 'The service is unavailable. Retrying at {time}.',
    itemsFailed: 'Could not load the items.',
    accountChanged: 'Your account changed. Load this again.',
    retry: 'Retry',
    crashed: 'Something went wrong',
    crashedDetail: 'The page hit an unexpected error. Reload to try again.',
    reload: 'Reload',
    configUnavailable: 'The app could not load its configuration',
    configUnavailableDetail:
      'Reload to try again. If this keeps happening, the server is misconfigured.',
  },
} as const;
