import { runtimeConfig } from './runtime-config';

/** The backend origin that serves the API and `/auth/session/*`. */
export const apiBaseUrl: string = runtimeConfig().apiUrl;
