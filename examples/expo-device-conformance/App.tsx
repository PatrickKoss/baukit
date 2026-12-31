import { useEffect, useState, type ReactElement } from 'react';
import { Linking } from 'react-native';

import { DeviceConformance } from './src/device-conformance';
import { KeyboardProbe } from './src/keyboard-probe';
import { parseProbeLink, type ProbeSettings } from './src/keyboard-probe-link';
import { savedLink } from './src/result';

type Suite = 'loading' | 'device' | ProbeSettings;

export default function App(): ReactElement | null {
  const [suite, setSuite] = useState<Suite>('loading');

  useEffect(() => {
    void Linking.getInitialURL().then((url) => {
      setSuite(parseProbeLink(savedLink() ?? url) ?? 'device');
    });
  }, []);

  if (suite === 'loading') return null;
  return suite === 'device' ? <DeviceConformance /> : <KeyboardProbe {...suite} />;
}
