import { StrictMode } from 'react';
import type { Root } from 'react-dom/client';
import { QueryClientProvider } from '@tanstack/react-query';
import { installWebErrorHandlers } from '@baukit/telemetry-web';

import { App } from './App';
import { telemetry } from './api';
import { ApiUnavailableBanner, AppErrorBoundary } from './app-status';
import { createAppQueryClient } from './query-client';

/** Renders the app. `main.tsx` imports this only after the runtime config loaded. */
export function renderApp(root: Root): void {
  installWebErrorHandlers(telemetry);
  const queryClient = createAppQueryClient();
  root.render(
    <StrictMode>
      <AppErrorBoundary telemetry={telemetry}>
        <QueryClientProvider client={queryClient}>
          <ApiUnavailableBanner />
          <App />
        </QueryClientProvider>
      </AppErrorBoundary>
    </StrictMode>,
  );
}
