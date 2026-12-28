import { useLayoutEffect } from 'react';
import { createRoot } from 'react-dom/client';

import { startScrollHistory, stopScrollRestore } from '../scroll-history.js';

const options = new URLSearchParams(window.location.search);

/**
 * Opens at the top each time, with a second scroll in the next frame. Without `StrictMode`, whose second run
 * of the effect can fall into the next frame and move the last scroll out of the two frames of the restore.
 */
function Wizard() {
  useLayoutEffect(() => {
    if (options.get('stop') === 'wizard') stopScrollRestore();
    window.scrollTo(0, 0);
    const frame = requestAnimationFrame(() => {
      window.scrollTo(0, 0);
    });
    return () => {
      cancelAnimationFrame(frame);
    };
  }, []);
  return <h1>Wizard</h1>;
}

const root = createRoot(document.body.appendChild(document.createElement('div')));

function showPage(): void {
  root.render(<h1>Page</h1>);
}

function showWizard(): void {
  root.render(<Wizard />);
}

if (options.get('stop') === 'early') stopScrollRestore();
startScrollHistory();
document.body.style.height = '4000px';
window.addEventListener('popstate', showPage);
window.addEventListener('app-navigate', (event) => {
  window.history.pushState(null, '', (event as CustomEvent<string>).detail);
  showPage();
});

const mountAfter = Number(options.get('mount'));
if (window.location.pathname !== '/wizard/start') showPage();
else if (mountAfter === 0) showWizard();
else {
  showPage();
  setTimeout(showWizard, mountAfter);
}
