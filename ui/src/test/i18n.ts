// The client's copy is split by surface and by language so each entry point
// downloads only what it renders. A test renders whatever surfaces the case
// needs, so it starts with both languages fully loaded and switches locale the
// same way a page does.
import { loadAllCatalogs } from "@/shared/i18n";

await Promise.all([loadAllCatalogs("en-US"), loadAllCatalogs("zh-CN")]);
