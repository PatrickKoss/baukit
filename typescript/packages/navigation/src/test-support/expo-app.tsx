import { ExpoRoot } from 'expo-router';
import { createRoot } from 'react-dom/client';

import { expoTree } from './expo-tree.js';

createRoot(document.body.appendChild(document.createElement('div'))).render(
  <ExpoRoot context={expoTree} />,
);
