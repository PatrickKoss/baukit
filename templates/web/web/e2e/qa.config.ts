import type { Page } from '@playwright/test';

import { PRODUCT_NAME } from '../src/product.ts';
{% if context.backend and context.auth_enabled %}import {
  ACCOUNT_API_STUBS,
  ACCOUNT_ROUTES,
  accountStubs,
  PROTECTED_ACCOUNT_ROUTES,
} from './qa-account-pages.ts';
import { PERMISSION_OVERLAYS } from './qa-permissions.ts';
{% endif %}
/**
 * Product-owned input for the shared `qa-*` specs. Each spec iterates over this
 * file and nothing else, so a product changes its browser quality gate by
 * editing the lists below instead of editing specs.
 */

export type QaHttpMethod = 'GET' | 'POST' | 'PUT' | 'PATCH' | 'DELETE';

export interface QaApiStub {
  /** Glob passed to `page.route`, matched against the full request URL. */
  readonly url: string;
  /** HTTP method this stub answers. Leave unset to answer every method. */
  readonly method?: QaHttpMethod;
  readonly status: number;
  readonly body: unknown;
}

export interface QaRoute {
  /** Stable label used in test titles and axe attachment names. */
  readonly name: string;
  /** Path relative to the served app root. */
  readonly path: string;
  /** Accessible name of the level-1 heading the route must render. */
  readonly heading: string | RegExp;
  /**
   * Accessible name of a control on this route that is inert when activated, or that opens a
   * dialog which Escape closes. It must not navigate or submit. The focus-ring check clicks it and
   * then tabs back to it, so another side effect would move focus somewhere the test can never
   * return from.
   */
  readonly focusRingControl: string;
  readonly focusRingRole?: Parameters<Page['getByRole']>[0];
  readonly authenticated?: boolean;
  readonly apiStubs?: readonly QaApiStub[];
  /**
   * Why this page loads nothing from the API. The route state spec holds every API call open and
   * expects the settled page anyway. A page that loads anything leaves this unset.
   */
  readonly loadsNothing?: string;
  /** API calls that may fail without a message on this route only, each with the reason. */
  readonly silentCalls?: readonly QaException[];
  readonly checkScroll?: boolean;
  /** Set to false for a page without the elements that `geometry` names. */
  readonly checkGeometry?: boolean;
  readonly screenSelector?: string;
}

export interface QaOverlay {
  readonly name: string;
  /** Route to load before opening the overlay. */
  readonly path: string;
  /** Accessible name of the control that opens the overlay. */
  readonly trigger: string;
  /** Accessible name of the resulting `role="dialog"`. */
  readonly dialog: string;
  /** Accessible name of the control expected to hold focus on open. */
  readonly initialFocus: string;
  /** Accessible name of the control that closes it without committing. */
  readonly dismiss: string;
  readonly authenticated?: boolean;
  readonly apiStubs?: readonly QaApiStub[];
  /**
   * `data-testid` of the scrim, when an outside click is a supported dismissal.
   * Leave unset for an overlay that deliberately requires an explicit choice.
   */
  readonly scrimTestId?: string;
}

interface QaSubmitTargetBase {
  readonly name: string;
  readonly path: string;
  /** Accessible name of the control that opens the form, when it is not inline. */
  readonly open?: string;
  /** Accessible name of the submit control. */
  readonly submit: string;
  /** Text that must appear exactly once after any number of submit activations. */
  readonly result: string;
  readonly authenticated?: boolean;
  readonly apiStubs?: readonly QaApiStub[];
}

export interface QaSubmitField {
  readonly field: string;
  readonly value: string;
}

export interface QaSubmitTarget extends QaSubmitTargetBase {
  readonly fields: readonly QaSubmitField[];
  readonly invalidField: string;
}

export interface QaRouteState {
  readonly name: string;
  /** Deep link that must land in a contextual state rather than a blank page. */
  readonly path: string;
  /** Heading the state renders. */
  readonly heading: string;
  /** Accessible name of the control that leaves the state. */
  readonly recovery: string;
  readonly recoveryRole?: 'button' | 'link';
  readonly authenticated?: boolean;
  readonly apiStubs?: readonly QaApiStub[];
}

export interface QaProtectedRoute {
  readonly name: string;
  readonly path: string;
  /** Glob for the API calls this route depends on. */
  readonly api: string;
  /** Text shown once those calls fail with 401. */
  readonly expiredMessage: string;
  /** Text that must not survive on screen once the session is gone. */
  readonly privateText: string;
  readonly authenticated?: boolean;
}

export interface QaStorageEntry {
  readonly key: string;
  readonly value: string;
}

export interface QaAuthentication {
  /** Holds the account hint only; tokens never reach browser storage. */
  readonly localStorage: readonly QaStorageEntry[];
  /** Stands in for the backend session routes that issue the in-memory access token. */
  readonly apiStubs: readonly QaApiStub[];
}

export interface QaConfig {
  /** Walked by qa-axe, qa-keyboard, and qa-scroll. */
  readonly routes: readonly QaRoute[];
  /** Checked for focus trap, Escape, outside click, and focus restoration. */
  readonly overlays: readonly QaOverlay[];
  /** Checked for double-submit and post-submit history guards. */
  readonly submits: readonly QaSubmitTarget[];
  /** Deep links that must render a contextual route state. */
  readonly routeStates: readonly QaRouteState[];
  /** Routes whose private data must disappear when the session expires. */
  readonly protectedRoutes: readonly QaProtectedRoute[];
  /** CSS selector for the element each route's scroller must be flush with. */
  readonly screenSelector: string;
  /** Selectors and threshold used by qa-geometry. */
  readonly geometry: QaGeometry;
  /** Stubbed API responses, so the browser gate needs no backend. */
  readonly apiStubs: readonly QaApiStub[];
  /** Two accounts' worth of stub data, to prove one never leaks into the other. */
  readonly accounts: readonly QaAccount[];
  /** Browser state installed before a case marked `authenticated` opens. */
  readonly authentication?: QaAuthentication;
  /** API calls that may fail without a message, each with the reason the user loses nothing. */
  readonly silentCalls?: readonly QaException[];
  /** Links that load the whole document again on purpose. */
  readonly reloadingLinks?: readonly QaException[];
  /** Dialogs that stay open on Escape on purpose. `make ui-explore` reads this list. */
  readonly dialogsThatStayOpen?: readonly QaDialogException[];
  /** Compared with `e2e/screenshots/baselines`, light and dark. Keep this list short. */
  readonly screenshots?: readonly QaScreenshot[];
  /** Text shown while a route loads. Defaults to `'Loading'`. */
  readonly loadingText?: string | RegExp;
}

export interface QaScreenshot {
  /** File name of the baseline, followed by the theme. */
  readonly name: string;
  readonly path: string;
  /** Text that shows once the screen is complete. */
  readonly ready: string;
  /** Accessible name of a button to press first. */
  readonly open?: string;
  /** CSS selector of the one component to capture. Leave it out to capture the whole page. */
  readonly component?: string;
  /** Defaults to `desktop`. */
  readonly viewport?: 'desktop' | 'mobile';
  readonly authenticated?: boolean;
  readonly apiStubs?: readonly QaApiStub[];
}

export interface QaException {
  /** Path as the browser requests it, without origin and query. */
  readonly path: string;
  readonly reason: string;
}

/**
 * A dialog that needs an answer, found by the `data-testid` of the dialog element or by its exact
 * accessible name. A test of the app has to name it, and it has to show a button that works.
 */
export type QaDialogException = { readonly reason: string } & (
  { readonly testId: string } | { readonly name: string }
);

export interface QaGeometry {
  readonly fixedNavigationSelector: string;
  readonly overlapTargetSelector: string;
  readonly scrollContainerSelector: string;
  readonly scrollTargetSelector: string;
  readonly interactiveTargetSelector: string;
  readonly minimumTargetSize: number;
}

export interface QaAccount {
  readonly name: string;
  /** Stubs applied while this account is signed in. */
  readonly apiStubs: readonly QaApiStub[];
  /** Text only this account may ever see. */
  readonly privateText: string;
}

const OWNER_ITEMS = [
  { id: '3f2a1b0c-4d5e-4f60-8a91-2b3c4d5e6f70', name: 'Owner item' },
  { id: '5c6d7e8f-9a0b-4c1d-8e2f-3a4b5c6d7e8f', name: 'Owner second item' },
];

const OTHER_ITEMS = [{ id: '9d8c7b6a-5f4e-4d3c-8b2a-1f0e9d8c7b6a', name: 'Other item' }];

const ITEM_API_STUBS: readonly QaApiStub[] = [{ url: '**/items', status: 200, body: OWNER_ITEMS }];

const TELEMETRY_API_STUB: QaApiStub = { url: '**/telemetry/v1/logs', status: 200, body: {} };

export const qaConfig: QaConfig = {
  routes: [
    {
      name: 'home',
      path: '/',
      heading: new RegExp(`^${PRODUCT_NAME}$`, 'u'),
      focusRingControl: 'Deny analytics',
      focusRingRole: 'button',
      screenSelector: '.shell',
      apiStubs: ITEM_API_STUBS,
{% if context.auth_enabled %}      authenticated: true,
{% endif %}    },
{% if context.auth_enabled %}    {
      name: 'delete-profile',
      path: '/?page=delete-profile',
      heading: new RegExp(`^${PRODUCT_NAME}$`, 'u'),
      focusRingControl: 'Deny analytics',
      focusRingRole: 'button',
      screenSelector: '.shell',
      apiStubs: ITEM_API_STUBS,
      authenticated: true,
    },
{% endif %}    {
      name: 'settings',
      path: '/?page=settings',
      heading: 'App settings',
      focusRingControl: 'Deny',
      focusRingRole: 'button',
      screenSelector: '.shell',
      checkGeometry: false,
{% if context.auth_enabled %}      authenticated: true,
{% else %}      loadsNothing: 'The app has no accounts, so every choice is stored in this browser.',
{% endif %}    },
{% if context.backend and context.auth_enabled %}    ...ACCOUNT_ROUTES,
{% endif %}  ],
  overlays: [
    {
      name: 'accessible-dialog',
      path: '/',
      trigger: 'Open dialog example',
      dialog: 'Accessible dialog example',
      initialFocus: 'Example name',
      dismiss: 'Cancel',
      apiStubs: ITEM_API_STUBS,
{% if context.auth_enabled %}      authenticated: true,
{% endif %}    },
{% if context.backend and context.auth_enabled %}    ...PERMISSION_OVERLAYS,
{% endif %}  ],
  submits: [
    {
      name: 'dialog-example',
      path: '/',
      open: 'Open dialog example',
      fields: [
        { field: 'Example name', value: 'Guarded example' },
        { field: 'Example note', value: 'Retained after validation.' },
      ],
      invalidField: 'Example name',
      submit: 'Save example',
      result: 'Saved once.',
      apiStubs: ITEM_API_STUBS,
{% if context.auth_enabled %}      authenticated: true,
{% endif %}    },
  ],
  routeStates: [
    {
      name: 'invalid-deep-link',
      path: '/?item=not-a-uuid',
      heading: 'Invalid link',
      recovery: 'Back to items',
      recoveryRole: 'button',
      apiStubs: ITEM_API_STUBS,
{% if context.auth_enabled %}      authenticated: true,
{% endif %}    },
    {
      name: 'missing-detail',
      path: '/?item=00000000-0000-4000-8000-000000000000',
      heading: 'Detail not found',
      recovery: 'Back to items',
      recoveryRole: 'link',
      apiStubs: ITEM_API_STUBS,
{% if context.auth_enabled %}      authenticated: true,
{% endif %}    },
  ],
  protectedRoutes: [
    {
      name: 'items',
      path: '/',
      api: '**/items',
{% if context.auth_enabled %}      expiredMessage: 'Sign in to open your local data partition.',
{% else %}      expiredMessage: 'Could not load the items.',
{% endif %}      privateText: 'Owner item',
{% if context.auth_enabled %}      authenticated: true,
{% endif %}    },
{% if context.backend and context.auth_enabled %}    ...PROTECTED_ACCOUNT_ROUTES,
{% endif %}  ],
  accounts: [
    {
      name: 'owner',
{% if context.auth_enabled %}      apiStubs: [
        { url: '**/items', status: 200, body: OWNER_ITEMS },
{% if context.backend %}        ...accountStubs('Owner item'),
{% endif %}        {
          url: '**/me',
          status: 200,
          body: { id: '00000000-0000-4000-8000-000000000001', subject: 'qa-owner' },
        },
      ],
{% else %}      apiStubs: [{ url: '**/items', status: 200, body: OWNER_ITEMS }],
{% endif %}      privateText: 'Owner item',
    },
    {
      name: 'other',
{% if context.auth_enabled %}      apiStubs: [
        { url: '**/items', status: 200, body: OTHER_ITEMS },
{% if context.backend %}        ...accountStubs('Other item'),
{% endif %}        {
          url: '**/me',
          status: 200,
          body: { id: '00000000-0000-4000-8000-000000000002', subject: 'qa-other' },
        },
      ],
{% else %}      apiStubs: [{ url: '**/items', status: 200, body: OTHER_ITEMS }],
{% endif %}      privateText: 'Other item',
    },
  ],
  dialogsThatStayOpen: [],
  screenshots: [
    {
      name: 'home',
      path: '/',
      ready: 'Owner item',
{% if context.auth_enabled %}      authenticated: true,
{% endif %}    },
    {
      name: 'home-mobile',
      path: '/',
      ready: 'Owner item',
      viewport: 'mobile',
{% if context.auth_enabled %}      authenticated: true,
{% endif %}    },
    {
      name: 'settings',
      path: '/?page=settings',
      ready: 'Preview',
{% if context.auth_enabled %}      authenticated: true,
{% endif %}    },
    {
      name: 'settings-mobile',
      path: '/?page=settings',
      ready: 'Preview',
      viewport: 'mobile',
{% if context.auth_enabled %}      authenticated: true,
{% endif %}    },
    {
      name: 'dialog',
      path: '/',
      open: 'Open dialog example',
      ready: 'Example note',
      component: '.dialog',
{% if context.auth_enabled %}      authenticated: true,
{% endif %}    },
    {
      name: 'route-state',
      path: '/?item=not-a-uuid',
      ready: 'Invalid link',
      component: '.route-state',
{% if context.auth_enabled %}      authenticated: true,
{% endif %}    },
    {
      name: 'load-failure',
      path: '/',
      ready: 'Could not load the items.',
      component: '.load-failure',
      apiStubs: [{ url: '**/items', status: 500, body: { title: 'Internal Server Error' } }],
{% if context.auth_enabled %}      authenticated: true,
{% endif %}    },
  ],
  screenSelector: '.shell',
  geometry: {
    fixedNavigationSelector: '[data-testid="primary-navigation"]',
    overlapTargetSelector: '.consent .action:last-child',
    scrollContainerSelector: '.items',
    scrollTargetSelector: '.item:first-child',
    interactiveTargetSelector: 'a, button, input',
    minimumTargetSize: 44,
  },
{% if context.auth_enabled %}  apiStubs: [
    ...ITEM_API_STUBS,
{% if context.backend %}    ...ACCOUNT_API_STUBS,
{% endif %}    TELEMETRY_API_STUB,
    {
      url: '**/me',
      status: 200,
      body: { id: '00000000-0000-4000-8000-000000000001', subject: 'qa-owner' },
    },
    {
      url: '**/me/consents',
      status: 200,
      body: { policyVersion: '1', purposes: ['analytics'], exempt: [], consents: [] },
    },
    {
      url: '**/me/consents/*',
      status: 200,
      body: [{ purpose: 'analytics', decision: 'denied', policyVersion: '1', source: 'user' }],
    },
    { url: '**/auth/session/logout', status: 200, body: {} },
    {
      url: '**/.well-known/openid-configuration',
      status: 503,
      body: { title: 'Service Unavailable' },
    },
  ],
  authentication: {
    localStorage: [
      {
        key: `${PRODUCT_NAME}:{{ "oidc" if context.auth_oidc else "local-oidc" }}:account`,
        value: JSON.stringify({ subject: 'qa-owner', signedInAt: Date.now() }),
      },
    ],
    apiStubs: [
      {
        url: '**/auth/session/refresh',
        status: 200,
        body: {
          accessToken: 'qa-access-token',
          expiresAt: Date.now() + 60 * 60 * 1000,
          subject: 'qa-owner',
        },
      },
    ],
  },
{% else %}  apiStubs: [...ITEM_API_STUBS, TELEMETRY_API_STUB],
{% endif %}};
