import { Text } from 'react-native';
import { useFlag } from '@baukit/flags-core/react';
import { render, screen } from '@testing-library/react-native';

import { AppFlags } from './flags';

const EXAMPLE_FLAG = 'example-flag';
const SERVED = { [EXAMPLE_FLAG]: true };

function FlagProbe() {
  return <Text testID="flag">{String(useFlag(EXAMPLE_FLAG, false))}</Text>;
}

describe('AppFlags', () => {
  it('serves the values the server sent', async () => {
    await render(
      <AppFlags values={SERVED}>
        <FlagProbe />
      </AppFlags>,
    );
    expect(screen.getByTestId('flag')).toHaveTextContent('true');
  });

  it('reads the code default without values', async () => {
    await render(
      <AppFlags>
        <FlagProbe />
      </AppFlags>,
    );
    expect(screen.getByTestId('flag')).toHaveTextContent('false');
  });
});
