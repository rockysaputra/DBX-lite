// Deterministic JSON layout for the large parity fixtures: indented like JSON.stringify(v, null, 2),
// except that any value whose one-line form fits in `width` columns stays on one line. A case
// list then reads one case per line, which keeps fixtures with thousands of cases reviewable.
// JSON.parse(compactJson(v)) deep-equals JSON.parse(JSON.stringify(v)).
export function compactJson(value, width = 200) {
  const render = (v, indent) => {
    const flat = JSON.stringify(v);
    if (flat === undefined) return "null";
    if (v === null || typeof v !== "object" || flat.length + indent.length <= width) return flat;
    const inner = `${indent}  `;
    if (Array.isArray(v)) {
      if (!v.length) return "[]";
      return `[\n${v.map((item) => inner + render(item, inner)).join(",\n")}\n${indent}]`;
    }
    const entries = Object.entries(v).filter(([, item]) => item !== undefined && typeof item !== "function");
    if (!entries.length) return "{}";
    return `{\n${entries.map(([key, item]) => `${inner}${JSON.stringify(key)}: ${render(item, inner)}`).join(",\n")}\n${indent}}`;
  };
  return `${render(value, "")}\n`;
}
