# Working on Speir

Instructions for AI agents, and a short tour for people. Speir is a small search server in Rust, built on Tantivy, that speaks a strict subset of the Elasticsearch API. How it works inside is in the [README](README.md#how-it-works), and what's planned or stays out is in the [roadmap](ROADMAP.md).

## The rule

**Give the same answer as Elasticsearch, or an error that says what's missing.** Never a different answer without an error.

- A parameter, field or option that Speir doesn't know is an error. Don't skip it, and don't accept it and do nothing, unless it can't change an answer (such as `refresh_interval`).
- Use `EsError::unsupported` in `src/error.rs` for what Elasticsearch has and Speir doesn't. The fuzzers count its "Speir doesn't support …" as refused, not as wrong.
- Don't guess what Elasticsearch does, and don't go by memory. Ask a real one, with the [compare-elasticsearch](.claude/skills/compare-elasticsearch/SKILL.md) skill. If you can't, say that it wasn't checked.
- Never edit `tests/golden.json` by hand, and never change an expected answer to make a test pass. It's recorded from a real Elasticsearch.
- Where Speir differs on purpose, it's in the README under "Where it differs from Elasticsearch". Keep that list true when behavior changes.

## Where things are

| | |
| --- | --- |
| `src/main.rs`, `src/api.rs`, `src/api/` | the server, its routes and the shape of the answers |
| `src/index.rs`, `src/ahead.rs` | one index on disk: the log of writes, commits, rebuilding, and reading its files |
| `src/mapping.rs`, `src/document.rs` | fields and their types, and turning JSON into a Tantivy document |
| `src/query.rs`, `src/search.rs`, `src/search/` | queries, and running them |
| `src/aggs.rs`, `src/aggs/` | aggregations |
| `src/analysis.rs`, `src/analysis/` | analyzers, languages and synonyms |
| `src/painless.rs`, `src/painless/`, `src/scripts.rs`, `src/scripts/` | the script language, and where scripts are used |
| `src/ingest.rs`, `src/ingest/` | processors and pipelines |
| `src/keys.rs` | API keys, and which records each may see |
| `node/` | the Node.js library, published as `@sneakykiwi/speir` |
| `examples/`, `bench/` | example searches and processors, and the benchmarks |

Every file in `src/` starts with a comment that says what it's for. Read that first. `src/analysis/snowball/` and `src/analysis/light.rs` were made by programs: don't edit them by hand.

## Build and test

**Build before every test run.** The Python tests start `target/release/speir` themselves, on a free port with a temporary folder, so without a build they test the old code. `SPEIR_BINARY` tests another binary.

```bash
cargo test && cargo build --release
python3 tests/compat.py
```

Run those two for every change to the server, and also:

| When you change | Run |
| --- | --- |
| nested objects | `python3 tests/objects.py` |
| fields with a `script` | `python3 tests/filled.py` |
| API keys, or a new way to read records | `python3 tests/access.py` |
| writing, commits, the log, starting up | `python3 tests/crash.py` and `python3 tests/backup.py` |
| what's on disk, or mappings | `python3 tests/upgrade.py` (Python 3.12 or newer) |
| processors | `python3 tests/process.py` |
| synonym sets | `python3 tests/sets.py` |
| `rrf` and `linear` | `python3 tests/ranks.py` |
| the shape of answers | `uv run --no-project --with 'elasticsearch==9.*' tests/clients.py` |
| the Node.js library, or answers it reads | `cd node && npm ci && npm test` |
| `examples/files` | `cd examples/files && npm ci && npm test` |

GitHub runs most of these on every pull request, but not `backup.py`, `ranks.py` or `clients.py`. `.github/workflows/tests.yml` has the list; a new test belongs in it too.

A new feature or a fix needs a case that fails without it. For answers that Elasticsearch gives too, that's a line in `tests/compat.py`, recorded from a real one.

## What must not break

- **Confirmed writes.** A write is answered once it's in the log on disk. After a crash at any moment, it's still there.
- **Old data.** A new version opens the data folder of every earlier one. If what's on disk changes, raise `FORMAT` in `src/mapping.rs`, and have `Mapping::load` say which older indexes must be rebuilt.
- **Hidden records.** With a limited API key, a hidden record gives the same answer as one that was never saved: in counts, suggestions, errors and everything else. The one exception is scores, as the README says.
- **Memory.** It searches 5 million records in 256 MB. Don't keep something in memory for every record or every different value. Take the numbers in `BENCHMARKS.md` from a run, never from an estimate.

## Style

- Don't run `cargo fmt`, and don't reformat lines you aren't changing. The code isn't formatted with it, and it would change nearly every file.
- Fix warnings from `cargo build` in code you add. Clippy's older ones can stay.
- Add a dependency only when it's worth its size. Turn off default features you don't need.
- Write docs, comments and errors in short, plain sentences. Say what something does for the person using it.
- Commit messages say what changed for the user, then why. Look at `git log` for the tone.

## Licenses

Speir is MIT. Parts follow Apache Lucene and Elasticsearch 7.10, which are under the Apache License 2.0, and `NOTICE` lists them. **Don't copy or translate code from later versions of Elasticsearch**: their licenses don't allow it here. Their documentation and the answers of a running one are fine to go by. If you follow another project's code, add it to `NOTICE`.

## Ask first

Don't push, publish a release, or change settings on GitHub unless the person you work for asked for that. Publishing a release puts a version on npm that can't be replaced. The steps are in the [release](.claude/skills/release/SKILL.md) skill.
