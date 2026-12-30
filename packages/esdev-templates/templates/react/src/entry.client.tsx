import { StrictMode } from "react";
import { createRoot, hydrateRoot } from "react-dom/client";
import { App } from "./App.tsx";

const root = document.getElementById("root");
const app = (
  <StrictMode>
    <App />
  </StrictMode>
);

// Markup rendered ahead of time is adopted; an empty root is rendered into.
if (root?.firstElementChild) {
  hydrateRoot(root, app);
} else if (root) {
  createRoot(root).render(app);
}
