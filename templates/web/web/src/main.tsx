import { createApiFetch } from '@baukit/api-runtime';
{% if context.pwa %}import { reportLoadedFiles } from '@baukit/pwa-web';
{% endif %}import { createRoot, type Root } from 'react-dom/client';

import { RuntimeConfigFailure } from './app-status';
import { loadRuntimeConfig, setRuntimeConfig } from './runtime-config';
import { followSettings } from './settings/follow-settings';
import './styles.css';

const element = document.querySelector<HTMLDivElement>('#root');
if (element === null) {
  throw new Error('Missing #root element.');
}

async function start(root: Root): Promise<void> {
  try {
    const sameOrigin = createApiFetch({
      baseUrl: window.location.origin,
      environment: import.meta.env.MODE,
    });
    setRuntimeConfig(await loadRuntimeConfig(sameOrigin));
  } catch {
    root.render(<RuntimeConfigFailure />);
    return;
  }
  const { renderApp } = await import('./bootstrap');
  renderApp(root);
}

followSettings(document.documentElement, window.matchMedia('(prefers-color-scheme: dark)'));
void start(createRoot(element));
{% if context.pwa %}reportLoadedFiles();
{% endif %}