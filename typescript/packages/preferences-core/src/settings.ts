export type SettingsLocale = 'en' | 'de' | 'es';

export type SettingsGroupId =
  'appearance' | 'language' | 'notifications' | 'connections' | 'privacy' | 'sync' | 'about';

/** What the app does, which decides the optional groups of its settings screen. */
export interface SettingsApp {
  /** The app sends reminders or push notifications. */
  readonly notifies: boolean;
  /** People can connect other apps, API tokens or agents. */
  readonly connects: boolean;
  /** The app keeps data on the device and syncs it. */
  readonly syncs: boolean;
}

interface SettingsGroupRule {
  readonly id: SettingsGroupId;
  readonly slot: number;
  readonly requiredBy?: keyof SettingsApp;
}

/** The place between notifications and connections where a product puts its own groups. */
export const PRODUCT_SETTINGS_SLOT = 4;

const GROUP_RULES: readonly SettingsGroupRule[] = [
  { id: 'appearance', slot: 1 },
  { id: 'language', slot: 2 },
  { id: 'notifications', slot: 3, requiredBy: 'notifies' },
  { id: 'connections', slot: 5, requiredBy: 'connects' },
  { id: 'privacy', slot: 6 },
  { id: 'sync', slot: 7, requiredBy: 'syncs' },
  { id: 'about', slot: 8 },
];

/** The shared groups in the order a settings screen shows them. */
export const SETTINGS_GROUPS: readonly SettingsGroupId[] = GROUP_RULES.map(({ id }) => id);

/** The shared groups this kind of app shows, in order. */
export function requiredSettingsGroups(app: SettingsApp): SettingsGroupId[] {
  return GROUP_RULES.filter(({ requiredBy }) => requiredBy === undefined || app[requiredBy]).map(
    ({ id }) => id,
  );
}

export interface SettingsLabels {
  readonly groups: Readonly<Record<SettingsGroupId, string>>;
  /** Entries of the profile menu. Sign out is always the last one. */
  readonly menu: {
    readonly profile: string;
    readonly settings: string;
    readonly integrations: string;
    readonly signOut: string;
  };
  readonly appearance: {
    readonly mode: string;
    readonly system: string;
    readonly light: string;
    readonly dark: string;
    readonly primaryColor: string;
    readonly secondaryColor: string;
    readonly preview: string;
  };
  readonly language: {
    readonly language: string;
    readonly system: string;
  };
  readonly about: {
    readonly version: string;
    readonly imprint: string;
    readonly privacyPolicy: string;
    readonly terms: string;
    readonly accessibility: string;
    readonly credits: string;
  };
  readonly deleteProfile: string;
}

export const SETTINGS_LABELS: Readonly<Record<SettingsLocale, SettingsLabels>> = {
  en: {
    groups: {
      appearance: 'Appearance',
      language: 'Language and region',
      notifications: 'Notifications',
      connections: 'Connections and access',
      privacy: 'Privacy',
      sync: 'Sync and storage',
      about: 'About and legal',
    },
    menu: {
      profile: 'Profile',
      settings: 'App settings',
      integrations: 'Integrations',
      signOut: 'Sign out',
    },
    appearance: {
      mode: 'Appearance mode',
      system: 'System',
      light: 'Light',
      dark: 'Dark',
      primaryColor: 'Primary color',
      secondaryColor: 'Secondary color',
      preview: 'Preview',
    },
    language: { language: 'Language', system: 'System' },
    about: {
      version: 'Version',
      imprint: 'Imprint',
      privacyPolicy: 'Privacy policy',
      terms: 'Terms of use',
      accessibility: 'Accessibility statement',
      credits: 'Credits',
    },
    deleteProfile: 'Delete profile',
  },
  de: {
    groups: {
      appearance: 'Darstellung',
      language: 'Sprache und Region',
      notifications: 'Benachrichtigungen',
      connections: 'Verbindungen und Zugriff',
      privacy: 'Datenschutz',
      sync: 'Synchronisierung',
      about: 'Info und Rechtliches',
    },
    menu: {
      profile: 'Profil',
      settings: 'App-Einstellungen',
      integrations: 'Integrationen',
      signOut: 'Abmelden',
    },
    appearance: {
      mode: 'Erscheinungsbild',
      system: 'System',
      light: 'Hell',
      dark: 'Dunkel',
      primaryColor: 'Hauptfarbe',
      secondaryColor: 'Zweitfarbe',
      preview: 'Vorschau',
    },
    language: { language: 'Sprache', system: 'System' },
    about: {
      version: 'Version',
      imprint: 'Impressum',
      privacyPolicy: 'Datenschutzerklärung',
      terms: 'Nutzungsbedingungen',
      accessibility: 'Erklärung zur Barrierefreiheit',
      credits: 'Mitwirkende',
    },
    deleteProfile: 'Profil löschen',
  },
  es: {
    groups: {
      appearance: 'Apariencia',
      language: 'Idioma y región',
      notifications: 'Notificaciones',
      connections: 'Conexiones y acceso',
      privacy: 'Privacidad',
      sync: 'Sincronización y almacenamiento',
      about: 'Información y avisos legales',
    },
    menu: {
      profile: 'Perfil',
      settings: 'Ajustes de la aplicación',
      integrations: 'Integraciones',
      signOut: 'Cerrar sesión',
    },
    appearance: {
      mode: 'Modo de apariencia',
      system: 'Sistema',
      light: 'Claro',
      dark: 'Oscuro',
      primaryColor: 'Color principal',
      secondaryColor: 'Color secundario',
      preview: 'Vista previa',
    },
    language: { language: 'Idioma', system: 'Sistema' },
    about: {
      version: 'Versión',
      imprint: 'Aviso legal',
      privacyPolicy: 'Política de privacidad',
      terms: 'Condiciones de uso',
      accessibility: 'Declaración de accesibilidad',
      credits: 'Créditos',
    },
    deleteProfile: 'Eliminar perfil',
  },
};

/** One group as the screen shows it: a shared id, or the product's own id and name. */
export interface SettingsGroup {
  readonly id: string;
  readonly label: string;
}

export type SettingsGroupProblem =
  /** The app needs this group and does not show it. */
  | 'missing'
  /** The app shows an optional group although it declares that it does not need it. */
  | 'undeclared'
  | 'duplicate'
  /** A shared group has another name than {@link SETTINGS_LABELS}. */
  | 'renamed'
  /** A product group uses the name of a shared group. */
  | 'reserved-label'
  /** The group comes after one that belongs below it. */
  | 'misplaced';

export interface SettingsGroupViolation {
  readonly group: string;
  readonly problem: SettingsGroupProblem;
  readonly message: string;
}

export interface SettingsGroupsInput {
  readonly app: SettingsApp;
  readonly locale: SettingsLocale;
  /** The groups in the order the screen shows them. */
  readonly groups: readonly SettingsGroup[];
}

function labelViolation(
  { id, label }: SettingsGroup,
  locale: SettingsLocale,
): SettingsGroupViolation | undefined {
  const labels = SETTINGS_LABELS[locale].groups;
  const shared = SETTINGS_GROUPS.find((group) => group === id);
  if (shared !== undefined) {
    return labels[shared] === label
      ? undefined
      : {
          group: id,
          problem: 'renamed',
          message: `Group "${id}" is named "${label}" and must be "${labels[shared]}" in ${locale}.`,
        };
  }
  return Object.values(labels).includes(label)
    ? {
        group: id,
        problem: 'reserved-label',
        message: `Product group "${id}" uses the name "${label}" of a shared group.`,
      }
    : undefined;
}

function slotOf(id: string): number {
  return GROUP_RULES.find((rule) => rule.id === id)?.slot ?? PRODUCT_SETTINGS_SLOT;
}

function orderViolations(groups: readonly SettingsGroup[]): SettingsGroupViolation[] {
  return groups.flatMap(({ id }, index) => {
    const before = groups.slice(0, index).find((earlier) => slotOf(earlier.id) > slotOf(id));
    return before === undefined
      ? []
      : [
          {
            group: id,
            problem: 'misplaced' as const,
            message: `Group "${id}" must come before "${before.id}".`,
          },
        ];
  });
}

/**
 * Checks the groups of a settings screen against the shared contract and returns every problem. An
 * id the contract does not know is a product group and belongs between notifications and
 * connections. It needs no test framework, so Vitest and Jest can both assert an empty result.
 */
export function checkSettingsGroups(input: SettingsGroupsInput): SettingsGroupViolation[] {
  const { app, locale, groups } = input;
  const required = requiredSettingsGroups(app);
  const shown = groups.map(({ id }) => id);
  const missing = required
    .filter((id) => !shown.includes(id))
    .map((id) => ({
      group: id,
      problem: 'missing' as const,
      message: `Group "${id}" is missing.`,
    }));
  const undeclared = SETTINGS_GROUPS.filter(
    (id) => shown.includes(id) && !required.includes(id),
  ).map((id) => ({
    group: id,
    problem: 'undeclared' as const,
    message: `The screen shows group "${id}", but the app says that it does not need it.`,
  }));
  const duplicates = shown
    .filter((id, index) => shown.indexOf(id) !== index)
    .map((id) => ({
      group: id,
      problem: 'duplicate' as const,
      message: `Group "${id}" is listed more than once.`,
    }));
  const labels = groups.flatMap((group) => labelViolation(group, locale) ?? []);
  return [...missing, ...undeclared, ...duplicates, ...labels, ...orderViolations(groups)];
}
