/* @refresh reload */
import { render } from "@solidjs/web";

import HostApp from "@/pages/hosting";
import "./styles.css";

const root = document.getElementById("root");
if (!root) throw new Error("The root element is missing.");

render(() => <HostApp />, root);
