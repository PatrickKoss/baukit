/** The part of the props that Expo Router passes to the `tabBar` of `Tabs`. */
export interface SectionTabs {
  readonly navigation: {
    emit(event: {
      readonly type: 'tabPress';
      readonly target: string;
      readonly canPreventDefault: true;
    }): { readonly defaultPrevented: boolean };
    navigate(route: {
      readonly name: string;
      readonly params: undefined;
      readonly merge: true;
    }): void;
  };
  readonly state: {
    readonly index: number;
    readonly routes: readonly { readonly key: string; readonly name: string }[];
  };
}

/**
 * Presses the section `name` of `Tabs`. Another section opens on the screen where the user left it.
 * The open section goes to its first screen and adds no history entry. `name` is the name of the
 * route below the tab layout, such as `index` or `library`. Returns false when `Tabs` has no such
 * route or a `tabPress` listener called `preventDefault`.
 */
export function pressSection({ navigation, state }: SectionTabs, name: string): boolean {
  const route = state.routes.find((candidate) => candidate.name === name);
  if (route === undefined) return false;
  const event = navigation.emit({ type: 'tabPress', target: route.key, canPreventDefault: true });
  if (event.defaultPrevented) return false;
  const isOpen = state.routes[state.index]?.key === route.key;
  if (!isOpen) navigation.navigate({ name, params: undefined, merge: true });
  return true;
}
