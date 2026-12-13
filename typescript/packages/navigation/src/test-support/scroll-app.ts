import { startScrollHistory } from '../scroll-history.js';

const LOADING_MS = 100;
const heights: Record<string, string> = { '/scroll/list': '4000px', '/scroll/detail': '3000px' };

/** Shows the page of the address after a moment, as an app does that loads its data first. */
function render(): void {
  const { pathname } = window.location;
  const heading = document.createElement('h1');
  heading.textContent = pathname;
  document.body.replaceChildren(heading);
  setTimeout(() => {
    document.body.style.height = heights[pathname] ?? '';
  }, LOADING_MS);
  document.body.style.height = '';
}

startScrollHistory();
window.addEventListener('popstate', render);
window.addEventListener('app-navigate', (event) => {
  const { pathname } = window.location;
  window.history.pushState(null, '', (event as CustomEvent<string>).detail);
  if (window.location.pathname !== pathname) render();
});
render();
