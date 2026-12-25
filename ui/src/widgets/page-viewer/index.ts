import { lazy } from "solid-js";

export { default as PageCard } from "./ui/PageCard";

const PageViewer = lazy(() => import("./ui/PageViewer"));

export { PAGE_CARD_KIND, pageCardReference } from "./ui/pageCardReference";
export { PageViewer, PageViewer as default };
