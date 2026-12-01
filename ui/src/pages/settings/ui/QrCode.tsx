import qrcode from "qrcode-generator";
import { createMemo } from "solid-js";

// The invitation and Authenticator panels show a one-time value a phone scans.
// Both draw the code's own module grid, with a light ground and the quiet zone a
// scanner expects, so the modules stay crisp at any size.
export default function QrCode(props: { value: string; label: string }) {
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
      class="invite__qr"
      role="img"
      aria-label={props.label}
      viewBox={`0 0 ${code().size} ${code().size}`}
      width="200"
      height="200"
      shape-rendering="crispEdges"
    >
      <rect class="invite__qr-ground" width={code().size} height={code().size} />
      <path class="invite__qr-modules" d={code().path} />
    </svg>
  );
}
