import { readFileSync, writeFileSync, mkdirSync } from "node:fs";
import { spawnSync } from "node:child_process";
const base = "crates/templates/static/js";
const dictionary = JSON.parse(readFileSync("crates/templates/locales/ui.json"));
for (const name of ["favorites.js", "favorite-panel.js"]) {
  const source = readFileSync(base + "/" + name, "utf8");
  for (const [lang, labels] of Object.entries(dictionary)) {
    if (lang === "ru") continue;
    const file = source.replace(
      /"([^"\\\n]*[а-яА-ЯёЁ][^"\\\n]*)"/g,
      (_, label) => {
        const key = label.trim();
        if (!labels[key]) throw Error(lang + " missing " + key);
        return JSON.stringify(label.replace(key, () => labels[key]));
      },
    );
    const dir = base + "/fav-lang/" + lang;
    mkdirSync(dir, { recursive: true });
    if (
      spawnSync(process.execPath, ["--input-type=module", "--check"], {
        input: file,
      }).status
    )
      throw Error(lang + " " + name);
    writeFileSync(dir + "/" + name, file);
  }
}
