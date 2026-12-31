import { useEffect, useState, type ReactElement } from 'react';
import { Linking } from 'react-native';

import { DeviceConformance } from './src/device-conformance';
import { DIALOG_PROBE_LINK, DialogProbe } from './src/dialog-probe';
import { KeyboardProbe } from './src/keyboard-probe';
import { parseProbeLink, type ProbeSettings } from './src/keyboard-probe-link';
import { savedLink } from './src/result';

type Suite = 'loading' | 'device' | 'dialogs' | ProbeSettings;

export default function App(): ReactElement | null {
  const [suite, setSuite] = useState<Suite>('loading');

  useEffect(() => {
    void Linking.getInitialURL().then((url) => {
      const link = savedLink() ?? url;
      setSuite(link === DIALOG_PROBE_LINK ? 'dialogs' : (parseProbeLink(link) ?? 'device'));
    });
  }, []);

  if (suite === 'loading') return null;
  if (suite === 'dialogs') return <DialogProbe />;
  return suite === 'device' ? <DeviceConformance /> : <KeyboardProbe {...suite} />;
}
