// @vitest-environment jsdom

import { useFlag } from '@baukit/flags-core/react';
import { cleanup, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it } from 'vitest';

import { AppFlags } from './flags';

const EXAMPLE_FLAG = 'example-flag';
const SERVED = { [EXAMPLE_FLAG]: true };

function FlagProbe() {
  return <output>{String(useFlag(EXAMPLE_FLAG, false))}</output>;
}

afterEach(cleanup);

describe('AppFlags', () => {
  it('serves the values the server sent', () => {
    render(
      <AppFlags values={SERVED}>
        <FlagProbe />
      </AppFlags>,
    );
    expect(screen.getByRole('status').textContent).toBe('true');
  });

  it('reads the code default without values', () => {
    render(
      <AppFlags>
        <FlagProbe />
      </AppFlags>,
    );
    expect(screen.getByRole('status').textContent).toBe('false');
  });
});
