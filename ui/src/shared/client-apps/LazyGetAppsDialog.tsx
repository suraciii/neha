import { Loading, lazy } from "solid-js";
import FaultBoundary from "@/shared/ui/FaultBoundary";
import type { GetAppsDialogProps } from "./GetAppsDialog";

const LazyDialog = lazy(() => import("./GetAppsDialog"));

export function GetAppsDialog(props: GetAppsDialogProps) {
  return (
    <FaultBoundary modal onClose={() => props.onClose()}>
      <Loading fallback={null}>
        <LazyDialog {...props} />
      </Loading>
    </FaultBoundary>
  );
}
