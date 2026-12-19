import { readdirSync, readFileSync, statSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import en from "../i18n/en.json";
import es from "../i18n/es.json";

type Tree = { [key: string]: string | Tree };

function flatten(tree: Tree, prefix = ""): string[] {
  return Object.entries(tree).flatMap(([k, v]) =>
    typeof v === "string" ? [prefix + k] : flatten(v, `${prefix}${k}.`),
  );
}

function sourceFiles(dir: string): string[] {
  return readdirSync(dir).flatMap((name) => {
    const path = join(dir, name);
    if (statSync(path).isDirectory()) return sourceFiles(path);
    const isSource = /\.(svelte|ts)$/.test(name) && !/\.test\.ts$/.test(name);
    return isSource ? [path] : [];
  });
}

/** Keys passed to `t("…")`, plus every quoted dotted literal such as `"position.ear"` (keys kept
    in maps, such as `POSITION_KEY`, and passed to `t` later). Source code has no other quoted
    dotted words; if one ever appears, exclude it here. */
const NOT_KEYS = new Set(["pcphonic.prefs.v1" /* the localStorage key of settings/prefs.ts */]);

function usedKeys(): Map<string, string> {
  const used = new Map<string, string>();
  const call = /\bt\(\s*["']([^"']+)["']/g;
  const literal = /["']([a-z][A-Za-z0-9_]*(?:\.[A-Za-z0-9_]+)+)["']/g;
  for (const file of sourceFiles(join(__dirname, ".."))) {
    const text = readFileSync(file, "utf8");
    for (const m of text.matchAll(call)) used.set(m[1], file);
    for (const m of text.matchAll(literal)) if (!NOT_KEYS.has(m[1])) used.set(m[1], file);
  }
  return used;
}

describe("i18n", () => {
  it("every_key_used_exists_in_es_and_en", () => {
    const es_keys = new Set(flatten(es as Tree));
    const en_keys = new Set(flatten(en as Tree));
    for (const [key, file] of usedKeys()) {
      expect(es_keys.has(key), `${key} missing in es.json (used in ${file})`).toBe(true);
      expect(en_keys.has(key), `${key} missing in en.json (used in ${file})`).toBe(true);
    }
  });

  it("es_and_en_have_the_same_keys", () => {
    expect(flatten(en as Tree).sort()).toEqual(flatten(es as Tree).sort());
  });

  it("no_string_names_discord", () => {
    // PCphonic is a microphone for all of Windows, not for one app.
    for (const [lang, tree] of [["es", es], ["en", en]] as const) {
      for (const key of flatten(tree as Tree)) {
        const text = key.split(".").reduce<unknown>((o, k) => (o as Tree)[k], tree) as string;
        expect(text, `${lang}: ${key}`).not.toMatch(/discord/i);
      }
    }
  });

  it("settings_copy_after_the_device_run", async () => {
    const { translate } = await import("./i18n");
    const t = (key: string) => translate(es as Tree, key);
    expect(t("settings.advanced")).toBe("Opciones avanzadas");
    expect((en as Tree).settings).toMatchObject({ advanced: "Advanced options" });
    // The height only drew the person, and "experts" became "advanced".
    const keys = flatten(es as Tree);
    for (const gone of ["settings.experts", "settings.height", "settings.heightNote", "settings.heightValue"]) {
      expect(keys, gone).not.toContain(gone);
    }
  });

  it("firewall_hint_asks_first", () => {
    // Shown under the code after 30 s: a first-time user may still be installing the phone app,
    // so it only applies once the code was scanned.
    expect((es as Tree).hint).toMatchObject({
      firewallMaybe:
        "¿Has escaneado el código y no conecta? Puede que Windows esté bloqueando PCphonic. Marca tu wifi como red privada.",
    });
    expect((en as Tree).hint).toMatchObject({
      firewallMaybe:
        "Scanned the code and it won't connect? Windows may be blocking PCphonic. Mark your wifi as a private network.",
    });
  });

  it("the_required_strings_exist", async () => {
    const { translate } = await import("./i18n");
    const t = (key: string) => translate(es as Tree, key);
    expect(t("app.name")).toBe("PCphonic");
    expect(t("position.ear")).toBe("En la oreja");
  });

  it("placeholders_are_replaced_and_unknown_keys_show_the_key", async () => {
    const { translate } = await import("./i18n");
    const dict = { hi: "Hola {name}, {name}!" };
    expect(translate(dict, "hi", { name: "Ana" })).toBe("Hola Ana, Ana!");
    expect(translate(dict, "nope")).toBe("nope");
  });

  it("english_only_when_the_webview_language_says_so", async () => {
    const { pickLanguage } = await import("./i18n");
    expect(pickLanguage("en-GB")).toBe("en");
    expect(pickLanguage("es-ES")).toBe("es");
    expect(pickLanguage("fr")).toBe("es");
    expect(pickLanguage(undefined)).toBe("es");
  });
});
