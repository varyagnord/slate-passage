/*! qrcode-generator | Copyright (c) 2009 Kazuhiko Arase | MIT License https://opensource.org/licenses/MIT */
import qrcode from "qrcode-generator";
export function generate(url) {
  const code = qrcode(0, "M");
  code.addData(url);
  code.make();
  const n = code.getModuleCount(),
    canvas = document.createElement("canvas");
  canvas.width = canvas.height = (n + 8) * 6;
  const c = canvas.getContext("2d");
  c.fillStyle = "white";
  c.fillRect(0, 0, canvas.width, canvas.height);
  c.fillStyle = "#111827";
  for (let i = 0; i < n; i++)
    for (let j = 0; j < n; j++)
      if (code.isDark(i, j)) c.fillRect((j + 4) * 6, (i + 4) * 6, 6, 6);
  return canvas;
}
