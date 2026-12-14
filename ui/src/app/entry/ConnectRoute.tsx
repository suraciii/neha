import type { DeploymentConfig } from "@/shared/api";
import { ConnectView } from "@/shared/authentication";

export default function ConnectRoute(props: {
  config: DeploymentConfig | null;
  pair: string | null;
  onAuthed: () => void;
  initiallyOffline: boolean;
  onRetryConfig: () => void;
}) {
  return (
    <ConnectView
      config={props.config}
      pair={props.pair}
      onAuthed={props.onAuthed}
      initiallyOffline={props.initiallyOffline}
      onRetryConfig={props.onRetryConfig}
    />
  );
}
