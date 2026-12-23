import qrcode from "qrcode-generator";

export interface QrSvgData {
  size: number;
  path: string;
}

const QUIET_ZONE = 4;

// Encode a string as a QR SVG path with a standard four-module quiet zone so
// LinkQr and account QrCode draw the exact same module grid.
export function buildQrSvg(value: string): QrSvgData {
  const qr = qrcode(0, "M");
  qr.addData(value);
  qr.make();
  const count = qr.getModuleCount();
  const modules: string[] = [];
  for (let row = 0; row < count; row += 1) {
    for (let col = 0; col < count; col += 1) {
      if (qr.isDark(row, col)) {
        modules.push(`M${col + QUIET_ZONE} ${row + QUIET_ZONE}h1v1h-1z`);
      }
    }
  }
  return { size: count + QUIET_ZONE * 2, path: modules.join("") };
}
