---
cairn: tasks
change: family-rulings-2026-12-07
---

- [x] Baseline: 149 lib tests, corpus 1 (2 ignored), integration 11, interop 0 (1 ignored), 4 doc tests; guard 42 hits
- [x] Scripted host to tests/scripted/mod.rs, public-API tests to six topical binaries, private-item tests kept in src/
- [x] `crlf_and_captured_headers` split: its `strip_spans` check is the src/ unit test `stripping_spans_cuts_the_flag_fields`
- [x] client.rs split into client/error.rs and client/std.rs, paths fixed in docs, examples, tests and spec
- [x] Guard to 0: headers, import order, item order
- [x] Gate: tests, clippy, no-default and per-feature checks, doc, verify.sh, guard, fmt
- [x] CHANGELOG, spec fold, log
