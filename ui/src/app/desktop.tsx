/* @refresh reload */
import { render } from "@solidjs/web";

import DesktopLauncher from "@/pages/desktop-launcher";
import "./styles.css";

const root = document.getElementById("root");
if (!root) throw new Error("The root element is missing.");

render(() => <DesktopLauncher />, root);
