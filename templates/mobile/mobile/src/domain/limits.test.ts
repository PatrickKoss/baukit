{% if not context.auth_enabled %}import limitsFixture from '../../../limits.json';
import { LimitError, ResourceMeasurementError } from '@baukit/data-contracts/limits';

import { LIMITS_POLICY, checkText } from './limits';

describe('limits policy call site', () => {
  it('loads the product-root policy', () => {
    expect(LIMITS_POLICY).toEqual(limitsFixture);
  });

  it('rejects text above the limit', () => {
    const allowed = LIMITS_POLICY.text.max_characters;
    expect(() => {
      checkText('title', 'é'.repeat(allowed));
    }).not.toThrow();
    const tooLong = () => {
      checkText('title', 'é'.repeat(allowed + 1));
    };
    expect(tooLong).toThrow(LimitError);
    expect(tooLong).toThrow('Limit exceeded for title: text_too_long');
  });

  it('passes measurement failures through', () => {
    expect(() => {
      checkText('title', '\ud800');
    }).toThrow(ResourceMeasurementError);
  });
});
{% endif %}