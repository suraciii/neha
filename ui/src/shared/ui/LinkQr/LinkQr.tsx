import qrcode from "qrcode-generator";
import { createMemo } from "solid-js";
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
  const code = createMemo(() => {
    const qr = qrcode(0, "M");
    qr.addData(props.value);
    qr.make();
    const count = qr.getModuleCount();
    const quiet = 4;
    const modules: string[] = [];
    for (let row = 0; row < count; row += 1) {
      for (let col = 0; col < count; col += 1) {
        if (qr.isDark(row, col)) modules.push(`M${col + quiet} ${row + quiet}h1v1h-1z`);
      }
    }
    return { size: count + quiet * 2, path: modules.join("") };
  });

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
