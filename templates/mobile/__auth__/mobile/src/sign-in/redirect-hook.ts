type PathRedirector = (path: string) => string | undefined;

let adapterRedirector: PathRedirector | undefined;

export function registerSignInRedirector(redirector: PathRedirector | undefined): void {
  adapterRedirector = redirector;
}

export function applySignInRedirector(path: string): string | undefined {
  return adapterRedirector?.(path);
}
