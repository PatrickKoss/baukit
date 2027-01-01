import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, within } from '@testing-library/react';
import { AppNavigation, SectionPicker, type NavigationIcon } from './web.js';
import type { NavigationItem, NavigationProfile } from './index.js';

const labels = {
  label: 'Primary',
  collapseLabel: 'Collapse navigation',
  expandLabel: 'Expand navigation',
  closeLabel: 'Close',
};

const icon: NavigationIcon = ({ active }) => <span>{active ? 'filled' : 'outline'}</span>;
const section: NavigationItem<string, NavigationIcon> = {
  id: 'progress',
  label: 'Progress',
  href: '/progress',
  icon,
  children: [
    { id: 'overview', label: 'Overview', href: '/progress', icon },
    { id: 'history', label: 'History', href: '/progress/history', icon },
  ],
};
const items = [{ id: 'home', label: 'Home', href: '/', icon }, section];
const profile: NavigationProfile<string> = { label: 'Account', initials: 'AB', href: '/profile' };
afterEach(cleanup);

describe('rail', () => {
  it('renders links and an active disclosure with children immediately below it', () => {
    const navigate = vi.fn();
    render(
      <AppNavigation
        {...labels}
        items={items}
        profile={profile}
        width={1024}
        pathname="/progress/history"
        onNavigate={navigate}
      />,
    );
    expect(screen.getByRole('link', { name: 'Home' }).getAttribute('href')).toBe('/');
    const parent = screen.getByRole('button', { name: 'Progress' });
    expect(parent.getAttribute('aria-expanded')).toBe('true');
    expect(parent.getAttribute('data-active')).toBe('ancestor');
    const activeChild = screen.getByRole('link', { name: 'History' });
    expect(activeChild.getAttribute('data-active')).toBe('page');
    expect(within(parent).getByText('filled')).toBeTruthy();
    expect(within(activeChild).getByText('filled')).toBeTruthy();
    expect(screen.getByRole('navigation').querySelectorAll('[data-active="page"]')).toHaveLength(1);
    expect(parent.nextElementSibling).toBe(screen.getByRole('group', { name: 'Progress' }));
    expect(parent.getAttribute('aria-controls')).toBe(parent.nextElementSibling?.id);
    expect(screen.getByRole('link', { name: 'History' }).getAttribute('aria-current')).toBe('page');
    fireEvent.click(parent);
    expect(parent.getAttribute('aria-expanded')).toBe('false');
    expect(screen.queryByRole('link', { name: 'History' })).toBeNull();
    expect(navigate).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole('link', { name: 'Home' }));
    expect(navigate).toHaveBeenCalledWith('/', expect.objectContaining({ defaultPrevented: true }));
  });
  it('fills the active parent in a collapsed rail and its child after expanding', () => {
    render(
      <AppNavigation
        {...labels}
        items={items}
        width={1024}
        pathname="/progress/history"
        defaultCollapsed
      />,
    );
    const parent = screen.getByRole('button', { name: 'Progress' });
    expect(parent.getAttribute('data-active')).toBe('page');
    expect(screen.queryByRole('link', { name: 'History' })).toBeNull();
    fireEvent.click(parent);
    expect(parent.getAttribute('data-active')).toBe('ancestor');
    expect(screen.getByRole('link', { name: 'History' }).getAttribute('data-active')).toBe('page');
  });
  it('fills an active main item without children', () => {
    render(<AppNavigation {...labels} items={items} width={1024} pathname="/" />);
    expect(screen.getByRole('link', { name: 'Home' }).getAttribute('data-active')).toBe('page');
    expect(screen.getByRole('button', { name: 'Progress' }).hasAttribute('data-active')).toBe(
      false,
    );
  });
  it('expands a collapsed rail and opens the clicked group', () => {
    const changed = vi.fn();
    render(
      <AppNavigation
        {...labels}
        items={items}
        width={1024}
        pathname="/"
        defaultCollapsed
        onCollapsedChange={changed}
      />,
    );
    expect(screen.getByRole('button', { name: 'Progress' }).title).toBe('Progress');
    fireEvent.click(screen.getByRole('button', { name: 'Progress' }));
    expect(changed).toHaveBeenCalledWith(false);
    expect(screen.getByRole('navigation').getAttribute('data-collapsed')).toBe('false');
    expect(screen.getByRole('button', { name: 'Progress' }).getAttribute('aria-expanded')).toBe(
      'true',
    );
    fireEvent.click(screen.getByRole('button', { name: 'Collapse navigation' }));
    expect(screen.getByRole('navigation').getAttribute('data-collapsed')).toBe('true');
    expect(screen.queryByRole('link', { name: 'History' })).toBeNull();
  });
  it('connects disclosures when product ids contain spaces', () => {
    render(
      <AppNavigation
        {...labels}
        items={[{ ...section, id: 'training progress' }]}
        width={1024}
        pathname="/progress"
      />,
    );
    const parent = screen.getByRole('button', { name: 'Progress' });
    const controls = parent.getAttribute('aria-controls');
    expect(controls).not.toMatch(/\s/);
    expect(document.getElementById(controls ?? '')).toBe(
      screen.getByRole('group', { name: 'Progress' }),
    );
  });
  it('respects controlled collapse and opens sections when the route changes', () => {
    const changed = vi.fn();
    const props = { items, width: 1024, onCollapsedChange: changed };
    const { rerender } = render(<AppNavigation {...labels} {...props} pathname="/" collapsed />);
    fireEvent.click(screen.getByRole('button', { name: 'Progress' }));
    expect(changed).toHaveBeenCalledWith(false);
    expect(screen.getByRole('navigation').getAttribute('data-collapsed')).toBe('true');
    rerender(
      <AppNavigation {...labels} {...props} pathname="/progress/history" collapsed={false} />,
    );
    expect(screen.getByRole('button', { name: 'Progress' }).getAttribute('aria-expanded')).toBe(
      'true',
    );
  });
  it('moves focus with arrows, Home and End through visible children and profile', () => {
    render(
      <AppNavigation
        {...labels}
        items={items}
        profile={profile}
        width={1024}
        pathname="/progress"
      />,
    );
    const home = screen.getByRole('link', { name: 'Home' });
    home.focus();
    fireEvent.keyDown(home, { key: 'ArrowDown' });
    expect(document.activeElement).toBe(screen.getByRole('button', { name: 'Progress' }));
    fireEvent.keyDown(document.activeElement ?? home, { key: 'ArrowDown' });
    expect(document.activeElement).toBe(screen.getByRole('link', { name: 'Overview' }));
    fireEvent.keyDown(document.activeElement ?? home, { key: 'End' });
    expect(document.activeElement).toBe(screen.getByRole('link', { name: 'AB, Account' }));
    fireEvent.keyDown(document.activeElement ?? home, { key: 'Home' });
    expect(document.activeElement).toBe(home);
  });
});
it.each([
  { metaKey: true },
  { ctrlKey: true },
  { shiftKey: true },
  { altKey: true },
  { button: 1 },
])('leaves modified clicks to the browser: %j', (modifier) => {
  const navigate = vi.fn();
  render(
    <AppNavigation {...labels} items={items} width={320} pathname="/" onNavigate={navigate} />,
  );
  expect(fireEvent.click(screen.getByRole('link', { name: 'Home' }), modifier)).toBe(true);
  expect(navigate).not.toHaveBeenCalled();
});
it('renders a real anchor through the optional link renderer', () => {
  render(
    <AppNavigation
      {...labels}
      items={items}
      width={320}
      pathname="/"
      renderLink={(props) => <a {...props} data-router="custom" />}
    />,
  );
  expect(screen.getByRole('link', { name: 'Home' }).getAttribute('data-router')).toBe('custom');
});
it('rotates active compact tabs and sends inactive tabs to their root', () => {
  const navigate = vi.fn();
  const { rerender } = render(
    <AppNavigation
      {...labels}
      items={items}
      width={1023}
      pathname="/progress"
      onNavigate={navigate}
    />,
  );
  fireEvent.click(screen.getByRole('link', { name: 'Progress' }));
  expect(screen.getByRole('link', { name: 'Progress' }).getAttribute('data-active')).toBe('page');
  expect(navigate).toHaveBeenLastCalledWith('/progress/history', expect.anything());
  rerender(
    <AppNavigation
      {...labels}
      items={items}
      width={320}
      pathname="/progress/history"
      onNavigate={navigate}
    />,
  );
  fireEvent.click(screen.getByRole('link', { name: 'Progress' }));
  expect(navigate).toHaveBeenLastCalledWith('/progress', expect.anything());
  fireEvent.click(screen.getByRole('link', { name: 'Home' }));
  expect(navigate).toHaveBeenLastCalledWith('/', expect.anything());
});
it('says which closed section and which profile menu hold the open page', () => {
  const navigation = (pathname: string) => (
    <AppNavigation
      {...labels}
      items={items}
      width={1024}
      pathname={pathname}
      profile={{
        label: 'Account',
        initials: 'AB',
        menu: [{ id: 'settings', label: 'Settings', href: '/settings' }],
      }}
    />
  );
  const current = (name: string) =>
    screen.getByRole('button', { name }).getAttribute('aria-current');
  const { rerender } = render(navigation('/progress/history'));
  fireEvent.click(screen.getByRole('button', { name: 'Progress' }));
  expect(screen.getByRole('button', { name: 'Progress' }).getAttribute('aria-expanded')).toBe(
    'false',
  );
  expect(current('Progress')).toBe('true');
  expect(current('AB, Account')).toBeNull();
  rerender(navigation('/settings'));
  expect(current('Progress')).toBeNull();
  expect(current('AB, Account')).toBe('true');
});
it.each([320, 1024])('keeps profile last at width %i', (width) => {
  render(
    <AppNavigation {...labels} items={items} profile={profile} width={width} pathname="/profile" />,
  );
  const links = within(screen.getByRole('navigation')).getAllByRole('link');
  expect(links.at(-1)).toBe(screen.getByRole('link', { name: 'AB, Account' }));
  expect(links.at(-1)?.getAttribute('data-active')).toBe('page');
  expect(links.at(-1)?.getAttribute('aria-current')).toBe('page');
});
it.each([
  ['/', null],
  ['/?page=settings', 'page'],
])('marks a profile page that differs only in the query at %s', (pathname, current) => {
  render(
    <AppNavigation
      {...labels}
      items={items}
      profile={{
        label: 'Settings',
        initials: 'S',
        href: '/?page=settings',
        matches: (address) => address === '/?page=settings',
      }}
      width={1024}
      pathname={pathname}
    />,
  );
  expect(screen.getByRole('link', { name: 'S, Settings' }).getAttribute('aria-current')).toBe(
    current,
  );
});
it('handles profile menu focus, disabled items, actions, Escape and outside clicks', () => {
  const action = vi.fn(() => {
    expect(screen.queryByRole('menu')).toBeNull();
    expect(document.activeElement).toBe(screen.getByRole('button', { name: 'AB, Account' }));
  });
  render(
    <AppNavigation
      {...labels}
      items={items}
      width={320}
      pathname="/"
      profile={{
        label: 'Account',
        initials: 'AB',
        menu: [
          { id: 'disabled', label: 'Unavailable', href: '/disabled', disabled: true },
          { id: 'settings', label: 'Settings', href: '/settings' },
          { id: 'signout', label: 'Sign out', onSelect: action },
        ],
      }}
    />,
  );
  const trigger = screen.getByRole('button', { name: 'AB, Account' });
  fireEvent.keyDown(trigger, { key: 'ArrowDown' });
  expect(document.activeElement).toBe(screen.getByRole('menuitem', { name: 'Settings' }));
  fireEvent.keyDown(document.activeElement ?? trigger, { key: 'End' });
  expect(document.activeElement).toBe(screen.getByRole('menuitem', { name: 'Sign out' }));
  fireEvent.keyDown(document.activeElement ?? trigger, { key: 'Escape' });
  expect(screen.queryByRole('menu')).toBeNull();
  expect(document.activeElement).toBe(trigger);
  fireEvent.click(trigger);
  fireEvent.click(screen.getByRole('menuitem', { name: 'Sign out' }));
  expect(action).toHaveBeenCalledOnce();
  expect(screen.queryByRole('menu')).toBeNull();
  fireEvent.click(trigger);
  fireEvent.pointerDown(document.body);
  expect(screen.queryByRole('menu')).toBeNull();
  fireEvent.click(trigger);
  fireEvent.keyDown(screen.getByRole('menuitem', { name: 'Settings' }), { key: 'Tab' });
  expect(screen.queryByRole('menu')).toBeNull();
});
it.each([undefined, false, true])(
  'selects a section page after closing with replace=%s',
  (replace) => {
    const navigate = vi.fn(() => {
      expect(screen.queryByRole('menu')).toBeNull();
      expect(document.activeElement).toBe(
        screen.getByRole('button', { name: 'Progress, Overview' }),
      );
    });
    render(
      <SectionPicker
        closeLabel="Close"
        item={section}
        pathname="/progress"
        onNavigate={navigate}
        {...(replace === undefined ? {} : { replace })}
      />,
    );
    fireEvent.click(screen.getByRole('button', { name: 'Progress, Overview' }));
    expect(screen.getByRole('menuitem', { name: 'History' }).hasAttribute('replace')).toBe(false);
    fireEvent.click(screen.getByRole('menuitem', { name: 'History' }));
    if (replace === true) {
      expect(navigate).toHaveBeenCalledWith('/progress/history', expect.anything(), {
        replace: true,
      });
    } else {
      expect(navigate).toHaveBeenCalledWith('/progress/history', expect.anything());
    }
    expect(navigate).toHaveBeenCalledTimes(1);
    expect(screen.queryByRole('menu')).toBeNull();
  },
);
it.each([undefined, false, true])('passes replace=%s to custom picker links', (replace) => {
  const rendered = vi.fn();
  const navigate = vi.fn();
  render(
    <SectionPicker
      closeLabel="Close"
      item={section}
      pathname="/progress"
      {...(replace === undefined ? {} : { replace })}
      onNavigate={navigate}
      renderLink={({ replace: linkReplace, ...props }) => {
        rendered(linkReplace);
        return <a {...props} data-router="custom" />;
      }}
    />,
  );
  fireEvent.click(screen.getByRole('button', { name: 'Progress, Overview' }));
  const expected = replace === true ? true : undefined;
  expect(rendered).toHaveBeenCalledWith(expected);
  for (const [value] of rendered.mock.calls) expect(value).toBe(expected);
  const history = screen.getByRole('menuitem', { name: 'History' });
  expect(history.getAttribute('data-router')).toBe('custom');
  fireEvent.click(history);
  if (replace === true) {
    expect(navigate).toHaveBeenCalledWith('/progress/history', expect.anything(), {
      replace: true,
    });
  } else {
    expect(navigate).toHaveBeenCalledWith('/progress/history', expect.anything());
  }
});
it('keeps an all-disabled profile menu dismissible with the keyboard', () => {
  render(
    <AppNavigation
      {...labels}
      items={items}
      width={320}
      pathname="/"
      profile={{
        label: 'Account',
        initials: 'AB',
        menu: [{ id: 'unavailable', label: 'Unavailable', href: '/settings', disabled: true }],
      }}
    />,
  );
  const trigger = screen.getByRole('button', { name: 'AB, Account' });
  fireEvent.keyDown(trigger, { key: 'ArrowDown' });
  const menu = screen.getByRole('menu');
  expect(document.activeElement).toBe(menu);
  fireEvent.keyDown(menu, { key: 'Escape' });
  expect(screen.queryByRole('menu')).toBeNull();
  expect(document.activeElement).toBe(trigger);
});

it('marks only the most-specific profile route current with query and hash hrefs', () => {
  const props = {
    ...labels,
    items,
    profile: {
      label: 'Account',
      initials: 'AB',
      menu: [
        { id: 'settings', label: 'App settings', href: '/settings' },
        { id: 'profile-data', label: 'Profile and data', href: '/settings/profile?tab=data#top' },
        { id: 'account-alias', label: 'Alias', href: '/account', matches: () => false },
      ],
    },
  };
  const { rerender } = render(
    <AppNavigation {...props} pathname="/settings/profile?tab=data#top" />,
  );
  fireEvent.click(screen.getByRole('button', { name: 'AB, Account' }));
  const menu = screen.getByRole('menu');
  expect(menu.querySelectorAll('[data-active="page"]')).toHaveLength(1);
  expect(menu.querySelectorAll('[aria-current="page"]')).toHaveLength(1);
  expect(
    screen.getByRole('menuitem', { name: 'Profile and data' }).getAttribute('aria-current'),
  ).toBe('page');
  expect(screen.getByRole('menuitem', { name: 'App settings' }).hasAttribute('data-active')).toBe(
    false,
  );
  rerender(<AppNavigation {...props} pathname="/settings/profile" />);
  expect(menu.querySelectorAll('[data-active="page"]')).toHaveLength(1);
  expect(menu.querySelectorAll('[aria-current="page"]')).toHaveLength(1);
  expect(
    screen.getByRole('menuitem', { name: 'Profile and data' }).getAttribute('aria-current'),
  ).toBe('page');
});
it('uses a profile entry matcher instead of its href', () => {
  render(
    <AppNavigation
      {...labels}
      items={items}
      pathname="/alias?tab=profile"
      profile={{
        label: 'Account',
        initials: 'AB',
        menu: [
          {
            id: 'profile-data',
            label: 'Profile and data',
            href: '/settings/profile',
            matches: (path) => path === '/alias?tab=profile',
          },
        ],
      }}
    />,
  );
  fireEvent.click(screen.getByRole('button', { name: 'AB, Account' }));
  expect(
    screen.getByRole('menuitem', { name: 'Profile and data' }).getAttribute('aria-current'),
  ).toBe('page');
});
it('uses product labels for the navigation and collapse controls', () => {
  render(
    <AppNavigation
      items={items}
      pathname="/"
      width={1024}
      closeLabel="Schließen"
      label="Hauptnavigation"
      collapseLabel="Einklappen"
      expandLabel="Ausklappen"
    />,
  );
  expect(screen.getByRole('navigation', { name: 'Hauptnavigation' })).toBeTruthy();
  fireEvent.click(screen.getByRole('button', { name: 'Einklappen' }));
  expect(screen.getByRole('button', { name: 'Ausklappen' })).toBeTruthy();
});

it.each([false, true])(
  'includes the profile subtitle in its label when collapsed is %s',
  (collapsed) => {
    render(
      <AppNavigation
        {...labels}
        items={items}
        width={1024}
        pathname="/"
        collapsed={collapsed}
        profile={{ label: 'Account', subtitle: 'Ada, syncing', initials: 'AD', href: '/profile' }}
      />,
    );
    expect(
      screen.getByRole('link', { name: 'AD, Account, Ada, syncing' }).getAttribute('href'),
    ).toBe('/profile');
  },
);

it('names the initials only while the avatar shows them', () => {
  render(
    <AppNavigation
      {...labels}
      items={items}
      width={1024}
      pathname="/"
      profile={{ ...profile, imageUrl: '/avatar.png' }}
    />,
  );
  const link = screen.getByRole('link', { name: 'Account' });
  const image = link.querySelector('img');
  if (image === null) throw new Error('The avatar has no image.');
  fireEvent.error(image);
  expect(screen.getByRole('link', { name: 'AB, Account' }).textContent).toBe('AB Account ');
});

it('renders the profile subtitle in the rail and in its menu', () => {
  render(
    <AppNavigation
      {...labels}
      items={items}
      width={1024}
      pathname="/"
      profile={{
        label: 'Account',
        subtitle: 'Ada, synced',
        initials: 'AD',
        menu: [{ id: 'settings', label: 'Settings', href: '/settings' }],
      }}
    />,
  );
  const button = screen.getByRole('button', { name: 'AD, Account, Ada, synced' });
  expect(within(button).getByText('Ada, synced')).not.toBeNull();
  fireEvent.click(button);
  const menu = screen.getByRole('menu', { name: 'Account, Ada, synced' });
  expect(within(menu).getByText('Account')).not.toBeNull();
  expect(within(menu).getByText('Ada, synced')).not.toBeNull();
  expect(within(menu).getByRole('menuitem', { name: 'Settings' })).not.toBeNull();
});

it.each([
  { width: 320, collapsed: false },
  { width: 1024, collapsed: false },
  { width: 1024, collapsed: true },
])('renders a custom profile avatar at $width px, collapsed=$collapsed', ({ width, collapsed }) => {
  const renderAvatar = vi.fn(({ active, size }: { active: boolean; size: number }) => (
    <span role="img" aria-label="Product glyph" data-testid="profile-glyph">
      {active ? 'Selected glyph' : 'Glyph'} at {size}
    </span>
  ));
  const { rerender } = render(
    <AppNavigation
      {...labels}
      items={items}
      width={width}
      pathname="/settings"
      collapsed={collapsed}
      profile={{
        label: 'Account',
        subtitle: 'Ada, synced',
        initials: 'AD',
        imageUrl: '/avatar.png',
        renderAvatar,
        menu: [{ id: 'settings', label: 'Settings', href: '/settings' }],
      }}
    />,
  );
  const button = screen.getByRole('button', { name: 'Account, Ada, synced' });
  expect(within(button).getByTestId('profile-glyph').textContent).toBe('Selected glyph at 28');
  expect(screen.queryByRole('img', { name: 'Product glyph' })).toBeNull();
  expect(button.querySelector('img')).toBeNull();
  expect(renderAvatar).toHaveBeenCalledWith({ active: true, size: 28 });
  button.focus();
  fireEvent.click(button);
  const menu = screen.getByRole('menu', { name: 'Account, Ada, synced' });
  expect(within(menu).getByText('Ada, synced')).not.toBeNull();
  expect(document.activeElement).toBe(within(menu).getByRole('menuitem', { name: 'Settings' }));
  fireEvent.keyDown(menu, { key: 'Escape' });
  expect(document.activeElement).toBe(button);
  rerender(
    <AppNavigation
      {...labels}
      items={items}
      width={width}
      pathname="/"
      collapsed={collapsed}
      profile={{ label: 'Account', initials: 'AD', renderAvatar, href: '/profile' }}
    />,
  );
  expect(screen.getByRole('link', { name: 'Account' }).textContent).toContain('Glyph at 28');
  expect(renderAvatar).toHaveBeenLastCalledWith({ active: false, size: 28 });
});

it.each([600, 1024])('enters the visible parent of a hidden active child at width %s', (width) => {
  const insights = {
    ...section,
    id: 'insights',
    label: 'Insights',
    href: '/insights',
    children: [{ id: 'charts', label: 'Charts', href: '/insights/charts' }],
  };
  render(
    <AppNavigation
      {...labels}
      items={[{ id: 'home', label: 'Home', href: '/', icon }, insights]}
      width={width}
      pathname="/insights/charts?range=4w"
      defaultCollapsed
    />,
  );
  const parent = screen.getByRole(width === 1024 ? 'button' : 'link', { name: 'Insights' });
  expect(parent.tabIndex).toBe(0);
  expect(screen.getByRole('link', { name: 'Home' }).tabIndex).toBe(-1);
  expect(screen.queryByRole('link', { name: 'Charts' })).toBeNull();
});

it('closes both menus with a visible localized control and restores focus', () => {
  const action = vi.fn();
  render(
    <>
      <AppNavigation
        {...labels}
        closeLabel="Menü schließen"
        items={items}
        pathname="/"
        profile={{
          label: 'Account',
          initials: 'AB',
          menu: [{ id: 'signout', label: 'Sign out', onSelect: action }],
        }}
      />
      <SectionPicker item={section} pathname="/progress" closeLabel="Auswahl schließen" />
    </>,
  );
  for (const [triggerName, closeName] of [
    ['AB, Account', 'Menü schließen'],
    ['Progress, Overview', 'Auswahl schließen'],
  ] as const) {
    const trigger = screen.getByRole('button', { name: triggerName });
    fireEvent.click(trigger);
    const close = screen.getByRole('button', { name: closeName });
    expect(close.textContent).toBe(closeName);
    expect(screen.getByRole('menu').contains(close)).toBe(false);
    fireEvent.click(close);
    expect(screen.queryByRole('menu')).toBeNull();
    expect(document.activeElement).toBe(trigger);
  }
  expect(action).not.toHaveBeenCalled();
});
it('marks danger actions and links without changing menu keyboard order', () => {
  render(
    <AppNavigation
      {...labels}
      items={items}
      pathname="/delete"
      profile={{
        label: 'Account',
        initials: 'AB',
        menu: [
          { id: 'settings', label: 'Settings', href: '/settings' },
          { id: 'delete', label: 'Delete account', href: '/delete', tone: 'danger' },
          { id: 'signout', label: 'Sign out', onSelect: vi.fn(), tone: 'danger' },
        ],
      }}
    />,
  );
  fireEvent.click(screen.getByRole('button', { name: 'AB, Account' }));
  const settings = screen.getByRole('menuitem', { name: 'Settings' });
  expect(settings.hasAttribute('data-tone')).toBe(false);
  fireEvent.keyDown(settings, { key: 'End' });
  const signout = screen.getByRole('menuitem', { name: 'Sign out' });
  expect(document.activeElement).toBe(signout);
  expect(signout.getAttribute('data-tone')).toBe('danger');
  expect(screen.getByRole('menuitem', { name: 'Delete account' }).getAttribute('data-tone')).toBe(
    'danger',
  );
  expect(
    screen.getByRole('menuitem', { name: 'Delete account' }).getAttribute('aria-current'),
  ).toBe('page');
});
it.each([
  { width: 320, collapsed: false },
  { width: 1024, collapsed: false },
  { width: 1024, collapsed: true },
])('renders web slots at $width, collapsed=$collapsed', ({ width, collapsed }) => {
  const brand = vi.fn(({ collapsed: small }: { collapsed: boolean }) => (
    <span>{small ? 'B' : 'Baukit'}</span>
  ));
  const accessory = vi.fn(() => <span role="status">Workout active</span>);
  render(
    <AppNavigation
      {...labels}
      items={items}
      pathname="/"
      width={width}
      collapsed={collapsed}
      renderBrand={brand}
      renderAccessory={accessory}
    />,
  );
  expect(brand).toHaveBeenCalledWith({ layout: width === 320 ? 'bar' : 'rail', collapsed });
  expect(accessory).toHaveBeenCalledWith({ layout: width === 320 ? 'bar' : 'rail', collapsed });
  expect(
    screen.getByText(collapsed ? 'B' : 'Baukit').closest('.bk-navigation-brand'),
  ).not.toBeNull();
  expect(within(screen.getByRole('navigation')).getByRole('status').textContent).toBe(
    'Workout active',
  );
});

it('omits web slots when their conditional content disappears', () => {
  const props = { ...labels, items, pathname: '/', width: 320 };
  const { rerender } = render(<AppNavigation {...props} renderBrand={() => <span>Baukit</span>} />);
  expect(screen.getByText('Baukit')).toBeTruthy();
  rerender(<AppNavigation {...props} renderBrand={() => null} renderAccessory={() => false} />);
  expect(screen.getByRole('navigation').querySelector('.bk-navigation-slots')).toBeNull();
});
