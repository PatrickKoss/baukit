import { expect, it } from 'vitest';

import cases from '../../fixtures/discount.json';
import { discountPercent } from './discount';

it.each(cases)('$name', ({ quantity, percent }) => {
  expect(discountPercent(quantity)).toBe(percent);
});
