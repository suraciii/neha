/* @refresh reload */
import "@/shared/styles/base.css";
import { render } from "@solidjs/web";

import SpacesMenu from "@/pages/spaces";

const root = document.getElementById("root");
if (!root) throw new Error("The root element is missing.");

render(() => <SpacesMenu />, root);
