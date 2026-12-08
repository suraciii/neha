/* @refresh reload */
import "@/shared/styles/base.css";
import { render } from "@solidjs/web";

import DesktopLauncher from "@/pages/desktop-launcher";

const root = document.getElementById("root");
if (!root) throw new Error("The root element is missing.");

render(() => <DesktopLauncher />, root);
