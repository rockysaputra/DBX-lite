// The bytes a generator's --check compares against. GPUI_CHECK_AGAINST (a file path) replaces the
// committed output, so tests can tamper with a temp copy instead of rewriting the shared fixture:
// rewrite-and-restore on the real file races with any concurrent run (two agents, parallel test
// files) and can leave the tampered bytes behind as "the original".
import { existsSync, readFileSync } from "node:fs";

export function readCurrent(output) {
  const path = process.env.GPUI_CHECK_AGAINST || output;
  return existsSync(path) ? readFileSync(path, "utf8") : null;
}
