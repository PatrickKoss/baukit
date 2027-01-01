// @vitest-environment jsdom
{% raw %}
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import { NavigationShell } from './navigation-shell';
import * as navigation from '@baukit/navigation/web';

vi.mock('@baukit/navigation/web', async (importOriginal) => ({
  ...(await importOriginal<typeof import('@baukit/navigation/web')>()),
}));

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});
it('rotates the active workspace tab and tracks browser history', () => {
  window.history.replaceState(null, '', '/');
  Object.defineProperty(window, 'innerWidth', {
    configurable: true,
    value: 320,
  });
  render(
    <>
      <h1>App</h1>
      <h2 id="items-title">Items</h2>
      <h2 id="privacy-title">Privacy</h2>
      <NavigationShell />
    </>,
  );
  fireEvent.click(screen.getByRole('link', { name: 'Workspace' }));
  expect(window.location.hash).toBe('#items-title');
  expect(screen.getByRole('link', { name: 'Workspace' }).getAttribute('aria-current')).toBe('page');
  fireEvent.click(screen.getByRole('link', { name: 'Workspace' }));
  expect(window.location.hash).toBe('#privacy-title');
  act(() => {
    window.history.replaceState(null, '', '/');
    window.dispatchEvent(new PopStateEvent('popstate'));
  });
  expect(screen.getByRole('link', { name: 'Home' }).getAttribute('aria-current')).toBe('page');
});
it('wires direct section selection and product-provided profile actions', () => {
  window.history.replaceState(null, '', '/');
  const signOut = vi.fn();
  render(
    <NavigationShell
      profile={{
        label: 'Account',
        initials: 'A',
        menu: [{ id: 'signout', label: 'Sign out', onSelect: signOut }],
      }}
    />,
  );
  fireEvent.click(screen.getByRole('button', { name: 'Workspace, Items' }));
  fireEvent.click(screen.getByRole('menuitem', { name: 'Privacy' }));
  expect(window.location.hash).toBe('#privacy-title');
  fireEvent.click(screen.getByRole('button', { name: 'A, Account' }));
  fireEvent.click(screen.getByRole('menuitem', { name: 'Sign out' }));
  expect(signOut).toHaveBeenCalledOnce();
});
it('applies replacement requested by the section picker', () => {
  const Picker = navigation.SectionPicker;
  vi.spyOn(navigation, 'SectionPicker').mockImplementation((props) => (
    <Picker {...props} replace />
  ));
  window.history.replaceState(null, '', '/');
  const replace = vi.spyOn(window.history, 'replaceState');
  const push = vi.spyOn(window.history, 'pushState');
  const onLocationChange = vi.fn();
  render(<NavigationShell onLocationChange={onLocationChange} />);
  fireEvent.click(screen.getByRole('button', { name: 'Workspace, Items' }));
  fireEvent.click(screen.getByRole('menuitem', { name: 'Privacy' }));
  expect(replace).toHaveBeenCalledWith(null, '', '/#privacy-title');
  expect(push).not.toHaveBeenCalled();
  expect(window.location.hash).toBe('#privacy-title');
  expect(onLocationChange).toHaveBeenCalledOnce();
});
it('reports pushed and popped locations to the product', () => {
  window.history.replaceState(null, '', '/');
  const onLocationChange = vi.fn();
  render(
    <NavigationShell
      onLocationChange={onLocationChange}
      profile={{
        label: 'Account',
        initials: 'A',
        menu: [{ id: 'delete', label: 'Delete profile', href: '/?page=delete' }],
      }}
    />,
  );
  fireEvent.click(screen.getByRole('button', { name: 'A, Account' }));
  fireEvent.click(screen.getByRole('menuitem', { name: 'Delete profile' }));
  expect(window.location.search).toBe('?page=delete');
  expect(onLocationChange).toHaveBeenCalledOnce();
  act(() => {
    window.history.replaceState(null, '', '/');
    window.dispatchEvent(new PopStateEvent('popstate'));
  });
  expect(onLocationChange).toHaveBeenCalledTimes(2);
});
it('renders German navigation labels from the catalog', () => {
  vi.spyOn(navigator, 'language', 'get').mockReturnValue('de-DE');
  window.history.replaceState(null, '', '/');
  Object.defineProperty(window, 'innerWidth', {
    configurable: true,
    value: 1024,
  });
  render(<NavigationShell />);
  fireEvent.click(screen.getByRole('button', { name: 'Arbeitsbereich, Einträge' }));
  fireEvent.click(screen.getByRole('button', { name: 'Menü schließen' }));
  expect(screen.queryByRole('menu')).toBeNull();
  expect(screen.getByRole('navigation', { name: 'Hauptnavigation' })).toBeTruthy();
  expect(screen.getByRole('link', { name: 'Startseite' })).toBeTruthy();
  fireEvent.click(screen.getByRole('button', { name: 'Navigation einklappen' }));
  expect(screen.getByRole('button', { name: 'Navigation ausklappen' })).toBeTruthy();
});
it('marks the root as placed only after the navigation mounted', () => {
  const root = document.documentElement;
  expect(root.hasAttribute('data-navigation-placed')).toBe(false);
  let placedDuringRender: boolean | undefined;
  function Probe(): null {
    placedDuringRender = root.hasAttribute('data-navigation-placed');
    return null;
  }
  const { unmount } = render(
    <>
      <Probe />
      <NavigationShell />
    </>,
  );
  expect(placedDuringRender).toBe(false);
  expect(root.hasAttribute('data-navigation-placed')).toBe(true);
  unmount();
  expect(root.hasAttribute('data-navigation-placed')).toBe(false);
});
{% endraw -%}
