import { requiredRegistrationFields } from './keycloak-theme-product.mjs';
import { adminRequest, realm, realmName } from './keycloak-theme-realm.mjs';

const PASSWORD_STEP = 'registration-password-action';

async function passwordStep(authentication, registrationFlow) {
  const steps = await adminRequest(
    `${authentication}/flows/${encodeURIComponent(registrationFlow)}/executions`,
  );
  const step = steps.find(({ providerId }) => providerId === PASSWORD_STEP);
  if (!step?.authenticationConfig) return step;
  const { config } = await adminRequest(
    `${authentication}/config/${encodeURIComponent(step.authenticationConfig)}`,
  );
  return { ...step, config };
}

/** The names of the fields that Keycloak requires on the registration form with the realm's settings. */
export async function expectedRegistrationFields(client) {
  const admin = `/admin/realms/${encodeURIComponent(realmName)}`;
  const current = await realm();
  return requiredRegistrationFields({
    realm: current,
    profile: await adminRequest(`${admin}/users/profile`),
    scopes: ['openid', ...(client.defaultClientScopes ?? [])],
    passwordStep: await passwordStep(`${admin}/authentication`, current.registrationFlow),
    requiredActions: await adminRequest(`${admin}/authentication/required-actions`),
  });
}

export async function registrationControls(registration) {
  return registration
    .locator('input:not([type="hidden"]):not([type="submit"]), select, textarea')
    .evaluateAll((elements) =>
      elements.map((element) => ({
        name: element.name,
        marked: Boolean(
          element
            .closest('.pf-v5-c-form__group, .pf-v6-c-form__group')
            ?.querySelector('.pf-v5-c-form__label-required, .pf-v6-c-form__label-required'),
        ),
        required: element.required,
        ariaRequired: element.getAttribute('aria-required') === 'true',
        accessibleName:
          element.getAttribute('aria-label')?.trim() ||
          Array.from(element.labels ?? [], (label) => label.textContent)
            .join(' ')
            .replaceAll('*', '')
            .trim(),
      })),
    );
}
