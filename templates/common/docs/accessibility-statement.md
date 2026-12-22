{% if context.web or context.mobile %}# Accessibility statement

This file is the starting point for the accessibility statement of {{ context.app_name }}. The
European Accessibility Act (Directive (EU) 2019/882) and its German implementation, the
Barrierefreiheitsstärkungsgesetz (BFSG), apply to consumer services offered since 28 June 2025.
A service covered by them must tell consumers how it meets the accessibility requirements (BFSG
section 14 and annex 3). EN 301 549 is the harmonised standard; its web and app clauses follow
WCAG 2.1 level AA.

Replace every `TODO(owner)` before you publish. Publish the German text for German consumers and
the English text where you also serve other markets. Link the statement from the footer or the
settings screen, and from the terms of service if that is where you publish service information.

## Fields to fill in

| Field | What to write |
|---|---|
| Provider | Legal name and postal address of the company offering the service |
| Scope | Every website URL and app (store name, platform, minimum version) the statement covers |
| Exemption | Whether the micro-enterprise exemption for services (BFSG section 3(3)) applies; if it does, you need no statement, but keep the reasoning on file |
| Conformance status | `fully`, `partially` or `not` conformant with EN 301 549 |
| Known gaps | Each part of the service that does not meet a requirement, the WCAG success criterion, the reason, and the date you plan to fix it |
| Assessment | Date and method: self-assessment, external audit, or both, and who carried it out |
| Feedback contact | Email address and a second channel (phone or form) for reporting barriers and asking for content in an accessible format |
| Response time | How quickly you answer a report, in working days |
| Enforcement | The market surveillance authority consumers can turn to |
| Last review | Date of the last review of this statement; review it at least once a year and after each major release |

## How the generated code supports the assessment

These checks run in the product's own gate. They are evidence for the assessment, not a substitute
for it. A manual pass with a screen reader on each platform is still required.

{% if context.web %}- `web/e2e/tests/qa-axe.spec.ts` runs axe against every route, overlay and route state listed in
  `web/e2e/qa.config.ts`, in Chromium and WebKit at desktop and mobile sizes, each in dark and in
  light mode. Any WCAG 2.2 level A or AA violation fails the run.
- `web/src/accessibility.test.tsx` runs the same scan in jsdom with the unit tests.
- The other `qa-*` specs check keyboard focus, overlays, target size and reflow at 320 CSS pixels.
- `web/eslint.config.js` turns on the recommended rules of `eslint-plugin-jsx-a11y`, and `pnpm lint`
  fails on any warning.
{% endif %}{% if context.mobile %}- `mobile/eslint.config.js` turns on every rule of `eslint-plugin-react-native-a11y`, and
  `pnpm lint` fails on any warning.
{% endif %}
## Statement (Deutsch)

### Erklärung zur Barrierefreiheit

TODO(owner): Name des Anbieters, Anschrift.

Diese Erklärung gilt für {{ context.app_name }}: TODO(owner): Webadressen und Apps mit Plattform und
Mindestversion.

#### Stand der Vereinbarkeit mit den Anforderungen

{{ context.app_name }} ist mit den Anforderungen der EN 301 549 TODO(owner): vollständig / teilweise
/ nicht vereinbar. Die Anforderungen ergeben sich aus dem Barrierefreiheitsstärkungsgesetz (BFSG)
und der zugehörigen Verordnung (BFSGV).

#### Wie der Dienst die Anforderungen erfüllt

TODO(owner): Beschreiben Sie in allgemein verständlicher Sprache, wie der Dienst bedienbar ist, zum
Beispiel mit Tastatur, Screenreader, vergrößerter Schrift und reduzierten Animationen.

#### Nicht barrierefreie Inhalte

TODO(owner): Für jeden Inhalt: was nicht barrierefrei ist, warum, welche Alternative es gibt und bis
wann er behoben wird. Ohne bekannte Mängel: "Uns sind keine Barrieren bekannt."

#### Erstellung dieser Erklärung

Diese Erklärung wurde am TODO(owner): Datum erstellt. Grundlage ist TODO(owner): eine
Selbstbewertung / eine Prüfung durch Name der Prüfstelle. Zuletzt überprüft am TODO(owner): Datum.

#### Feedback und Kontakt

Sind Ihnen Barrieren aufgefallen oder benötigen Sie Inhalte in einer barrierefreien Form? Schreiben
Sie uns an TODO(owner): E-Mail-Adresse oder rufen Sie uns an unter TODO(owner): Telefonnummer. Wir
antworten innerhalb von TODO(owner): Anzahl Arbeitstagen.

#### Durchsetzung

Wenn Sie der Meinung sind, dass der Dienst die Anforderungen nicht erfüllt, können Sie sich an die
zuständige Marktüberwachungsbehörde wenden: TODO(owner): Name und Kontakt der Behörde.

## Statement (English)

### Accessibility statement

TODO(owner): provider name, postal address.

This statement applies to {{ context.app_name }}: TODO(owner): website URLs and apps with platform
and minimum version.

#### Conformance status

{{ context.app_name }} is TODO(owner): fully / partially / not conformant with EN 301 549. The
requirements come from the European Accessibility Act as implemented in TODO(owner): the national
law, for Germany the BFSG and the BFSGV.

#### How the service meets the requirements

TODO(owner): describe in plain language how people can use the service, for example with a
keyboard, a screen reader, larger text and reduced motion.

#### Non-accessible content

TODO(owner): for each item, what is not accessible, why, which alternative exists, and when you
will fix it. With no known gaps: "We are not aware of any barriers."

#### Preparation of this statement

This statement was prepared on TODO(owner): date, based on TODO(owner): a self-assessment / an audit
by the name of the auditor. Last reviewed on TODO(owner): date.

#### Feedback and contact

If you find a barrier or need content in an accessible format, email TODO(owner): address or call
TODO(owner): phone number. We reply within TODO(owner): number of working days.

#### Enforcement

If you think the service does not meet the requirements, contact the market surveillance
authority: TODO(owner): name and contact details of the authority.
{% endif %}