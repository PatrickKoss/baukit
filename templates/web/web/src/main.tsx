import { createRoot, type Root } from 'react-dom/client';

import { RuntimeConfigFailure } from './app-status';
import { loadRuntimeConfig, setRuntimeConfig } from './runtime-config';
import './styles.css';

const element = document.querySelector<HTMLDivElement>('#root');
if (element === null) {
  throw new Error('Missing #root element.');
}

async function start(root: Root): Promise<void> {
  try {
    setRuntimeConfig(await loadRuntimeConfig());
  } catch {
    root.render(<RuntimeConfigFailure />);
    return;
  }
  const { renderApp } = await import('./bootstrap');
  renderApp(root);
}

void start(createRoot(element));
