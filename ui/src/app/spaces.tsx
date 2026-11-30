/* @refresh reload */
import { render } from "@solidjs/web";

import SpacesMenu from "@/pages/spaces";
import "./styles.css";

const root = document.getElementById("root");
if (!root) throw new Error("The root element is missing.");

render(() => <SpacesMenu />, root);
