import { register } from "node:module";

// A strict in-process stand-in for the Tauri IPC bridge, so the real Pinia stores can run under
// Node for the parity generators. `@tauri-apps/api/core` `invoke` calls
// `window.__TAURI_INTERNALS__.invoke(cmd, args)`; this installs that object.
//
// Every command must have a handler. A command without one is recorded in `unknown` and rejects,
// and the generator fails on it (see `assertNoUnknown`), so a Vue change that starts calling a
// new command shows up as a generator error rather than as silently different output.
export function installFakeTauri() {
  const state = { handlers: {}, calls: [], unknown: [], callbacks: new Map(), listeners: new Map(), nextId: 1 };
  // @tauri-apps/api/event: `listen` registers through these two plugin commands; `emit` below
  // delivers to the registered handlers, as the Tauri event bus would.
  const builtins = {
    "plugin:event|listen": ({ event, handler }) => {
      const eventId = state.nextId++;
      state.listeners.set(eventId, { event, handler });
      return eventId;
    },
    "plugin:event|unlisten": ({ eventId }) => void state.listeners.delete(eventId),
  };
  globalThis.window ??= globalThis;
  globalThis.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener: (_event, eventId) => void state.listeners.delete(eventId) };
  // The stores dispatch DOM events on window; give the Node global an EventTarget surface.
  if (typeof globalThis.dispatchEvent !== "function") {
    const events = new EventTarget();
    globalThis.addEventListener = events.addEventListener.bind(events);
    globalThis.removeEventListener = events.removeEventListener.bind(events);
    globalThis.dispatchEvent = events.dispatchEvent.bind(events);
  }
  globalThis.__TAURI_INTERNALS__ = {
    invoke: async (cmd, args = {}) => {
      const plain = args === undefined ? {} : JSON.parse(JSON.stringify(args));
      const call = { cmd, args: plain };
      state.calls.push(call);
      if (cmd in builtins) return builtins[cmd](plain);
      const handler = state.handlers[cmd];
      if (!(cmd in state.handlers)) {
        state.unknown.push(cmd);
        throw new Error(`fake tauri: no handler for command "${cmd}"`);
      }
      try {
        const result = typeof handler === "function" ? await handler(plain) : handler;
        call.response = result === undefined ? null : JSON.parse(JSON.stringify(result));
        return structuredClone(result);
      } catch (error) {
        call.error = error;
        throw error;
      }
    },
    transformCallback: (callback) => {
      const id = state.nextId++;
      state.callbacks.set(id, callback);
      return id;
    },
    unregisterCallback: () => undefined,
    convertFileSrc: (path) => path,
    metadata: { currentWindow: { label: "main" }, currentWebview: { label: "main", windowLabel: "main" } },
  };
  return {
    /** Replaces the handler table: `{ command: value | (args) => value }`. A thrown error rejects. */
    serve(handlers) {
      state.handlers = handlers;
    },
    /** Returns and clears the calls recorded since the last take. */
    takeCalls() {
      return state.calls.splice(0, state.calls.length);
    },
    /** Delivers a backend event to every `listen` handler registered for `event`. */
    emit(event, payload) {
      for (const [id, listener] of state.listeners) if (listener.event === event) state.callbacks.get(listener.handler)?.({ event, id, payload });
    },
    assertNoUnknown(label) {
      if (state.unknown.length) throw new Error(`${label}: the Vue code called commands the fake backend does not serve: ${[...new Set(state.unknown)].join(", ")}`);
    },
  };
}

/** Runs `fn` with console output muted (the stores log every metadata load). */
export async function quietly(fn) {
  const saved = { log: console.log, info: console.info, debug: console.debug, warn: console.warn };
  console.log = console.info = console.debug = console.warn = () => undefined;
  try {
    return await fn();
  } finally {
    Object.assign(console, saved);
  }
}

/**
 * Makes `import.meta.env` readable in the Vue sources loaded after this call, with the values the
 * Tauri Lite production build bakes in (apps/desktop/vite.config.ts: `mode === "lite"`).
 */
export function installViteEnv() {
  globalThis.__DBX_VITE_ENV__ = { MODE: "lite", DEV: false, PROD: true, SSR: false, BASE_URL: "/", VITE_DBX_LITE: "true" };
  register("./vite-env-loader.mjs", import.meta.url);
}
