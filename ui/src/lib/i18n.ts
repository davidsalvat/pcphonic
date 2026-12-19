import en from "../i18n/en.json";
import es from "../i18n/es.json";

type Tree = { [key: string]: string | Tree };
export type Vars = Record<string, string | number>;
export type Language = "es" | "en";

const dictionaries: Record<Language, Tree> = { es: es as Tree, en: en as Tree };

/** Spanish unless the webview language starts with "en". */
export function pickLanguage(webviewLanguage: string | undefined): Language {
  return webviewLanguage?.toLowerCase().startsWith("en") ? "en" : "es";
}

/** Looks up a dotted key and fills `{name}` placeholders. A missing key shows the key. */
export function translate(dict: Tree, key: string, vars?: Vars): string {
  let node: string | Tree | undefined = dict;
  for (const part of key.split(".")) {
    node = typeof node === "object" ? node[part] : undefined;
  }
  if (typeof node !== "string") return key;
  const text = node;
  return vars ? text.replace(/\{(\w+)\}/g, (m, name) => (name in vars ? String(vars[name]) : m)) : text;
}

/** The language the UI speaks (also for number formats). */
export const language = pickLanguage(typeof navigator === "undefined" ? undefined : navigator.language);

export function t(key: string, vars?: Vars): string {
  return translate(dictionaries[language], key, vars);
}
