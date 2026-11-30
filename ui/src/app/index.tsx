/* @refresh reload */
import { render } from "@solidjs/web";
import { registerServiceWorker } from "@/shared/lib/pwa";
import App from "./App";
import "./styles.css";

const root = document.getElementById("root");
if (!root) throw new Error("The root element is missing.");

registerServiceWorker();

render(() => <App />, root);
