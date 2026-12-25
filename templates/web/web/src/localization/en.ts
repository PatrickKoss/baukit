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
  home: {
    intro: 'A small Vite app reading the shared backend through TanStack Query.',
    signInFirst: 'Sign in to open your account.',
    itemsTitle: 'Items',
    loadingItems: 'Loading items…',
    emptyItems: 'No items yet.',
    localDataOpening: 'Preparing local account data…',
    signInForItems: 'Sign in to open your local data partition.',
    itemDetail: 'Item detail',
    backToItems: 'Back to items',
  },
  detailState: {
    loading: { title: 'Loading detail', text: 'Please wait while the detail loads.' },
    invalid: {
      title: 'Invalid link',
      text: 'This link does not contain a valid detail identifier.',
    },
    'not-found': {
      title: 'Detail not found',
      text: 'The requested detail is no longer available.',
    },
    error: { title: 'Could not load detail', text: 'Check your connection and try again.' },
  },
  consent: {
    title: 'Analytics privacy',
    current: 'Consent is',
    state: { unknown: 'unknown', granted: 'granted', denied: 'denied' },
    eventsDropped:
      'Events are dropped unless you explicitly allow analytics, and the generated app uses a no-op transport by default.',
    noEvents: 'No events leave the app by default.',
    allow: 'Allow analytics',
    deny: 'Deny analytics',
  },
  account: {
    signInWith: 'Sign in with {provider}',
    unreachable: 'Could not reach sign-in. You are still signed in.',
    signedInAs: 'Signed in as {subject}; internal user ID {id}.',
    confirming: 'confirming…',
    organization: 'Organization {id}',
    localData: {
      'signed-out': 'Local data: signed-out.',
      initializing: 'Local data: initializing.',
      ready: 'Local data: ready.',
      blocked: 'Local data: blocked.',
    },
    localDataNotOpened: 'Could not open your local account data.',
    localDataBlocked:
      'Local account data is blocked. Sign in again or contact support before continuing.',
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
