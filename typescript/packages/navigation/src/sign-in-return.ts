type PageStorage = Pick<Storage, 'getItem' | 'setItem' | 'removeItem'>;

export interface SignInReturnOptions<Route extends string> {
  readonly key: string;
  /** A function, because reading `window.sessionStorage` throws in a browser that blocks storage. */
  readonly storage: () => PageStorage;
  /** Use `createRouteGuard` with `keepQuery`, so that no one-time code of a query is stored. */
  readonly parse: (value: unknown) => Route | null;
}

export interface SignInReturn<Route extends string> {
  /** Keeps the route, or forgets the kept one when `parse` rejects the value. */
  readonly remember: (route: unknown) => void;
  /** Returns the kept route once. */
  readonly take: () => Route | null;
}

/**
 * Keeps a route of the app across the page load that ends a sign-in in the browser. Without storage
 * the user lands on the start page.
 */
export function createSignInReturn<Route extends string>({
  key,
  storage,
  parse,
}: SignInReturnOptions<Route>): SignInReturn<Route> {
  return {
    remember: (value) => {
      const route = parse(value);
      try {
        if (route === null) storage().removeItem(key);
        else storage().setItem(key, route);
      } catch {
        return;
      }
    },
    take: () => {
      try {
        const target = storage();
        const route = target.getItem(key);
        target.removeItem(key);
        return parse(route);
      } catch {
        return null;
      }
    },
  };
}
