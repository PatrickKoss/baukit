import { createRoot } from 'react-dom/client';
import { createBrowserRouter, useLocation, useNavigate } from 'react-router';
import { RouterProvider } from 'react-router/dom';

import { backOrReplace, browserNavigation } from '../back-or-replace.js';

const BASE = '/react-router';

function Screen() {
  const { pathname } = useLocation();
  const navigate = useNavigate();
  return (
    <>
      <h1>{pathname}</h1>
      <button
        onClick={() => {
          backOrReplace(browserNavigation(), `${BASE}/list`);
        }}
      >
        Back
      </button>
      {['/list', '/detail'].map((path) => (
        <button
          key={path}
          onClick={() => {
            void navigate(path);
          }}
        >
          {`Open ${path}`}
        </button>
      ))}
    </>
  );
}

createRoot(document.body.appendChild(document.createElement('div'))).render(
  <RouterProvider
    router={createBrowserRouter([{ path: '*', Component: Screen }], { basename: BASE })}
  />,
);
