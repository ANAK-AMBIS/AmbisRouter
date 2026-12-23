#!/usr/bin/env python3
"""Parse 9router vitest snapshot `golden-url-header.test.js.snap` into a structured
JSON fixture used by `crates/engine/tests/golden_url_headers.rs`.

Snapshot blocks are JS object literals serialized by vitest (quoted keys, trailing
commas). Each entry:

    exports[`GOLDEN buildUrl ... > {pid} \u2192 url (stream + non-stream) 1`] = `
    { "stream": "...", "nonStream": "..." }
    `;

We strip trailing commas and parse each block as JSON, keyed by provider id.

Usage:
    python scripts/parse-url-header-snapshot.py <snapshot.js.snap> <out.json>
"""
import json
import re
import sys


def parse_block(block: str):
    cleaned = re.sub(r",\s*([}\]])", r"\1", block)
    return json.loads(cleaned)


def main() -> int:
    if len(sys.argv) != 3:
        print(__doc__)
        return 2
    snap_path, out_path = sys.argv[1], sys.argv[2]
    with open(snap_path, "r", encoding="utf-8") as f:
        text = f.read()

    pattern = re.compile(r"exports\[`([^`]+)`\] = `\n(.*?)\n`;", re.DOTALL)
    result = {}
    count = 0
    for m in pattern.finditer(text):
        header = m.group(1)
        block = m.group(2)
        kind = "buildUrl" if "buildUrl" in header else "buildHeaders"
        tag = "headers" if kind == "buildHeaders" else "url"
        pid_m = re.search(r"> (.+?) \u2192 " + re.escape(tag) + r" \(", header)
        if pid_m is None:
            raise SystemExit(f"cannot parse pid from: {header}")
        pid = pid_m.group(1).strip()
        result.setdefault(pid, {})[kind] = parse_block(block)
        count += 1

    with open(out_path, "w", encoding="utf-8") as f:
        json.dump(result, f, indent=2, ensure_ascii=False)
    print(f"parsed {count} blocks across {len(result)} providers -> {out_path}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())