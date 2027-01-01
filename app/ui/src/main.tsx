import "./app/base.css";
import "./shared/ui/ui.css";
import "./app/app.css";
import { render } from "@solidjs/web";
import { App } from "./app/App.tsx";

// Watched from afar, everything has to be larger, and no media query tells a TV set.
if (/\bTV\b|Tizen|Web0S|AFT[A-Z]|BRAVIA|CrKey/.test(navigator.userAgent)) {
  document.documentElement.dataset.tv = "";
}

const root = document.getElementById("root");
if (root) {
  render(() => <App />, root);
}
