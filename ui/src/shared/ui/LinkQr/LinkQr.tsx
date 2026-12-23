import { createMemo } from "solid-js";
import { buildQrSvg } from "./qrMatrix";
import "./LinkQr.css";

// One public link's QR code, drawn as the account and Page codes are: a light
// ground with the quiet zone a scanner expects, so the modules stay crisp at
// any size. The ground and modules read the fixed QR tokens, independent of
// the theme. Callers size the code with their own class.
export interface LinkQrProps {
  value: string;
  label: string;
  class?: string;
}

export default function LinkQr(props: LinkQrProps) {
  const code = createMemo(() => buildQrSvg(props.value));

  return (
    <svg
      class={["link-qr", props.class ?? ""].filter(Boolean).join(" ")}
      role="img"
      aria-label={props.label}
      viewBox={`0 0 ${code().size} ${code().size}`}
      shape-rendering="crispEdges"
    >
      <rect class="link-qr__ground" width={code().size} height={code().size} />
      <path class="link-qr__modules" d={code().path} />
    </svg>
  );
}
