// Module loader hook for the parity generators: Vite replaces `import.meta.env` at build time, so
// under Node it is undefined. This rewrites it, in the Vue app's sources only, to the object that
// fake-tauri.mjs `installViteEnv` puts on globalThis (the Tauri Lite production values).
export async function load(url, context, nextLoad) {
  const loaded = await nextLoad(url, context);
  if (!url.includes("/apps/desktop/src/") || loaded.source == null) return loaded;
  const source = typeof loaded.source === "string" ? loaded.source : Buffer.from(loaded.source).toString("utf8");
  if (!source.includes("import.meta.env")) return loaded;
  return { ...loaded, source: source.replaceAll("import.meta.env", "globalThis.__DBX_VITE_ENV__") };
}
