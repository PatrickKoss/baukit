/** What a user of the app in `expo-tree.tsx` sees: one screen after another, and Back in reverse. */
interface Page {
  path: string;
  query: Readonly<Record<string, string>>;
}

interface Visit {
  readonly section: string;
  page: Page;
  /** The page as the user left it. A later visit can change `page`, because a stack reuses it. */
  left?: Page;
}

export type Step =
  | { readonly type: 'navigate' | 'push' | 'replace' | 'up'; readonly href: string }
  | { readonly type: 'press'; readonly section: string }
  | { readonly type: 'filter'; readonly q: string }
  | { readonly type: 'back' };

const LIBRARY = 'library';

function pageOf(href: string): Page {
  const { pathname, searchParams } = new URL(href, 'app://app');
  return { path: pathname, query: Object.fromEntries(searchParams) };
}

const sectionOf = ({ path }: Page) => (path.startsWith('/library') ? LIBRARY : path);

const addressOf = ({ path, query }: Page) =>
  [path, ...Object.entries(query).map(([name, value]) => `${name}=${value}`)].join(' ');

const lastIndexWhere = <Item>(items: readonly Item[], test: (item: Item) => boolean) =>
  items.map(test).lastIndexOf(true);

/**
 * `initialRouteName` puts a first screen below a deep link, although nobody saw it. Expo Router gives
 * it the parameters of the path.
 */
function screensBelow({ path }: Page): readonly Page[] {
  const id = /^\/library\/(\d+)$/.exec(path)?.[1];
  return id === undefined ? [] : [{ path: '/library', query: { id } }];
}

/**
 * The screens as the user saw them. The model has no screens above the tabs, because a replace there
 * drops the tabs together with their history.
 */
export class VisitModel {
  private readonly visits: Visit[];
  /** The pages that the `Stack` of the section `library` holds. */
  private stack: Page[] = [];
  /** The page each section showed last. A press on the section opens it again. */
  private readonly remembered = new Map<string, Page>();

  constructor(href: string) {
    const page = pageOf(href);
    this.visits = [{ section: sectionOf(page), page }];
    this.remembered.set(sectionOf(page), { ...page });
    if (sectionOf(page) !== LIBRARY) return;
    this.stack = [...screensBelow(page), page];
  }

  get shown(): string {
    return addressOf(this.last.page);
  }

  get canGoBack(): boolean {
    return this.popsStack || this.earlier() !== undefined;
  }

  take(step: Step): void {
    this.follow(step);
    this.remembered.set(this.last.section, { ...this.last.page });
  }

  private follow(step: Step): void {
    switch (step.type) {
      case 'navigate':
      case 'push':
        this.open(pageOf(step.href), step.type === 'push');
        break;
      case 'replace':
        this.replace(pageOf(step.href));
        break;
      case 'up':
        this.up(pageOf(step.href));
        break;
      case 'press':
        this.press(step.section);
        break;
      case 'filter':
        this.last.page.query = { ...this.last.page.query, q: step.q };
        break;
      case 'back':
        this.back();
    }
  }

  private get last(): Visit {
    const last = this.visits.at(-1);
    if (last === undefined) throw new Error('The app is closed.');
    return last;
  }

  /**
   * Back goes through the stack first, and only then through the tabs. A stack can hold the same page
   * twice, after a push or a replace to the page below, and Expo Router then shows both.
   */
  get popsStack(): boolean {
    return this.last.section === LIBRARY && this.stack.length > 1;
  }

  private visit(section: string, page: Page): void {
    this.last.left = { ...this.last.page };
    this.visits.push({ section, page });
  }

  /** A tab exists once, so the same tab with other parameters changes in place. */
  private open(page: Page, adds: boolean): void {
    const section = sectionOf(page);
    const isOpen = this.last.section === section;
    const target = section === LIBRARY ? this.stacked(page, adds && isOpen) : page;
    if (isOpen) this.last.page = target;
    else this.visit(section, target);
  }

  private replace(page: Page): void {
    const section = sectionOf(page);
    if (section === LIBRARY && this.last.section === LIBRARY) {
      this.stack[this.stack.length - 1] = page;
      this.last.page = page;
      return;
    }
    const target = section === LIBRARY ? this.stacked(page, false) : page;
    this.visits[this.visits.length - 1] = { section, page: target };
  }

  private up(page: Page): void {
    const below = lastIndexWhere(this.stack, ({ path }) => path === page.path);
    if (this.last.section !== LIBRARY || sectionOf(page) !== LIBRARY || below === -1) {
      this.replace(page);
      return;
    }
    this.stack.length = below + 1;
    this.last.page = Object.assign(this.stack[below] ?? page, page);
  }

  /** A press on the open section goes to the first screen of its stack. */
  private press(section: string): void {
    if (this.last.section === section) {
      if (section !== LIBRARY) return;
      this.stack.length = 1;
      this.last.page = this.topOr('/library');
      return;
    }
    const page = section === LIBRARY ? this.stack.at(-1) : this.remembered.get(section);
    this.open(page ?? pageOf(section === LIBRARY ? '/library' : section), false);
  }

  private topOr(href: string): Page {
    return this.stack.at(-1) ?? pageOf(href);
  }

  /** Opens `page` in the stack, which overwrites its open page when both have the same path. */
  private stacked(page: Page, adds: boolean): Page {
    const top = this.stack.at(-1);
    if (top?.path === page.path && !adds) return Object.assign(top, { ...page });
    this.stack.push(page);
    return page;
  }

  /**
   * The visit that Back opens. It skips a visit that would show the open page again, and one whose page
   * the stack no longer has on top, because the stack showed that page before Back reached the tabs.
   */
  private earlier(): number | undefined {
    const at = lastIndexWhere(this.visits, (visit) => {
      if (visit === this.last) return false;
      if (visit.section !== this.last.section) return true;
      if (visit.section === LIBRARY && visit.page !== this.stack.at(-1)) return false;
      return addressOf(visit.left ?? visit.page) !== this.shown;
    });
    return at === -1 ? undefined : at;
  }

  /**
   * A visit gets its page back as the user left it. When the stack no longer has that page on top, the
   * section opens on the page that is.
   */
  private back(): void {
    if (this.popsStack) {
      this.stack.pop();
      this.last.page = this.topOr('/library');
      return;
    }
    const at = this.earlier();
    if (at === undefined) return;
    this.visits.length = at + 1;
    const { section, page, left } = this.last;
    if (section !== LIBRARY) {
      this.last.page = left ?? page;
    } else if (this.stack.at(-1) === page) {
      Object.assign(page, left);
    } else {
      this.last.page = this.topOr('/library');
    }
  }
}
