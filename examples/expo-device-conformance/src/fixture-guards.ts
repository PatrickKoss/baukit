import type { ZonedTimeVectorFixture } from '@baukit/localization-core/vectors';
import type { NotificationPlanVectorFixture } from '@baukit/notifications-core/vectors';
import { isOneOf } from '@baukit/type-guards';

import type planVectors from '../../../fixtures/notifications/plan-vectors-v1.json';
import type zonedVectors from '../../../fixtures/zoned-time/vectors-v1.json';

const isGapPolicy = isOneOf(['reject', 'shiftForward']);
const isFoldPolicy = isOneOf(['earlier', 'later']);
const isTransition = isOneOf(['none', 'gap', 'fold']);
const isZonedTimeError = isOneOf([
  'invalid_civil_date',
  'invalid_civil_time',
  'invalid_time_zone',
  'nonexistent_local_time',
]);
const isSkipReason = isOneOf(['past', 'outside_horizon', 'nonexistent_local_time']);

// TypeScript types the JSON files itself, except that string unions become `string`.
export function isZonedTimeFixture(
  fixture: typeof zonedVectors,
): fixture is typeof zonedVectors & ZonedTimeVectorFixture {
  return (
    fixture.gapPolicies.every(isGapPolicy) &&
    fixture.foldPolicies.every(isFoldPolicy) &&
    fixture.cases.every(
      ({ transition, outcomes }) =>
        (transition === null || isTransition(transition)) &&
        outcomes.every(
          (outcome) =>
            isGapPolicy(outcome.gap) &&
            isFoldPolicy(outcome.fold) &&
            (!('error' in outcome) || isZonedTimeError(outcome.error)),
        ),
    )
  );
}

export function isPlanFixture(
  fixture: typeof planVectors,
): fixture is typeof planVectors & NotificationPlanVectorFixture {
  return fixture.cases.every(
    ({ input, expected }) =>
      isGapPolicy(input.gap) &&
      isFoldPolicy(input.fold) &&
      ('error' in expected ||
        (expected.schedule.every(({ transition }) => isTransition(transition)) &&
          expected.skipped.every(({ reason }) => isSkipReason(reason)))),
  );
}
