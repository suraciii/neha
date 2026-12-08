/* @refresh reload */
import "@/shared/styles/base.css";
import { render } from "@solidjs/web";

import HostApp from "@/pages/hosting";

const root = document.getElementById("root");
if (!root) throw new Error("The root element is missing.");

render(() => <HostApp />, root);
