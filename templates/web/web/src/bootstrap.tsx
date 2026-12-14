import { StrictMode } from 'react';
import type { Root } from 'react-dom/client';
import { QueryClientProvider } from '@tanstack/react-query';
import { startScrollHistory } from '@baukit/navigation';
import { AppErrorBoundary, installWebErrorHandlers } from '@baukit/telemetry-web';

import { App } from './App';
import { telemetry } from './api';
import { crashCopy } from './api-status';
import { ApiUnavailableBanner } from './app-status';
import { AppFlags } from './flags';
import { createAppQueryClient } from './query-client';

/** Renders the app. `main.tsx` imports this only after the runtime config loaded. */
export function renderApp(root: Root): void {
  installWebErrorHandlers(telemetry);
  startScrollHistory();
  const queryClient = createAppQueryClient();
  root.render(
    <StrictMode>
      <AppErrorBoundary telemetry={telemetry} copy={crashCopy()}>
        <QueryClientProvider client={queryClient}>
          <AppFlags>
            <ApiUnavailableBanner />
            <App />
          </AppFlags>
        </QueryClientProvider>
      </AppErrorBoundary>
    </StrictMode>,
  );
}
