// The search page's public API: what the shell and the other surfaces read.
import { lazy } from "solid-js";

export const SearchPage = lazy(() => import("./ui/SearchPage"));
