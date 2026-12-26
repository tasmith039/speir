---
name: compare-elasticsearch
description: Compare Speir with a real Elasticsearch in Docker, with random searches and recorded answers. Use when adding or changing how Speir answers a request, checking what Elasticsearch really does, recording cases for tests/compat.py, running tests/fuzz.py or tests/fuzzers, or before a release.
---

# Compare with a real Elasticsearch

The recorded answers in `tests/golden.json` only cover the cases somebody thought of. The fuzzers find the rest.

## 1. Start it

Use the version that the answers were recorded with. If the image isn't there yet, ask before downloading it: it's large.

```bash
VERSION=$(python3 -c "import json; print(json.load(open('tests/golden.json'))['elasticsearch'])")
docker image inspect "docker.elastic.co/elasticsearch/elasticsearch:$VERSION" --format 'already here'
```

One container per fuzzer that runs at the same time, because they all use an index with the same name. For three, with 1 GB of heap each:

```bash
for p in 9200 9201 9202; do
  docker run -d --name speir-es-$p -p 127.0.0.1:$p:9200 -e discovery.type=single-node -e xpack.security.enabled=false \
    -e xpack.ml.enabled=false -e ingest.geoip.downloader.enabled=false -e action.destructive_requires_name=false \
    -e cluster.routing.allocation.disk.threshold_enabled=false -e ES_JAVA_OPTS="-Xms1g -Xmx1g" \
    docker.elastic.co/elasticsearch/elasticsearch:$VERSION
done
for p in 9200 9201 9202; do
  until curl -fsS localhost:$p/_cluster/health >/dev/null 2>&1; do sleep 2; done
  curl -fsS -XPUT localhost:$p/_cluster/settings -H 'content-type: application/json' \
    -d '{"persistent": {"script.max_compilations_rate": "1000000/1m"}}'
done
```

Without that last setting, Elasticsearch refuses scripts after a while, and `scripts` and `templates` report differences that aren't there.

**Only ever use an Elasticsearch made for this.** The tests delete and replace indexes in it.

## 2. Ask it one thing

To find out what Elasticsearch does, send the same request to both and compare the whole answer, errors too. Start Speir on another port with an empty folder:

```bash
cargo build --release
SPEIR_LISTEN=127.0.0.1:9300 SPEIR_DATA=$(mktemp -d) target/release/speir
```

## 3. Run the fuzzers

Each one tests one feature, and starts its own Speir from `target/release/speir`. So build first.

```bash
cargo build --release
python3 tests/fuzzers/nested.py 1 400                             # seed, and how many requests
ES=http://localhost:9201 python3 tests/fuzzers/several.py 1 500   # another container
python3 tests/fuzz.py localhost:9200 localhost:9300 -n 3000 --seed 1   # this one needs a Speir that's running
```

- After a change, run the ones for that feature. Before a release, run all of them, with seeds that weren't used before.
- Always run `several` when a change touches searching. It has found regressions that every other test missed.
- Some take a mode as a third argument, and `complete` needs one: `many`, `one` or `equal`. It's at the top of the file or where it reads `sys.argv`. `common.py` isn't a fuzzer.

## 4. Read what they print

- `refused` is fine: Speir said what it doesn't support.
- `DIFF` and `STATUS` are differences. `SETUP` means that preparing the indexes went differently, so fix that first.

For each difference, before you change anything:

1. See if it's known: the README's "Where it differs from Elasticsearch", ties between completions, and the last digits of scores. `nested`, `complete … one`, `strings` and `places` still report some of these.
2. See if it's new. Build an earlier version in another folder and run the same seed with `SPEIR_BINARY=/path/to/that/speir`. A difference that only the new one has is a regression.
3. Make the request as small as you can while the answers still differ.

Fix it, or make it an error that says what's missing. If Speir is right and Elasticsearch isn't, add it to the README's list.

## 5. Record it

Add a line to `tests/compat.py` for what you found. Then:

```bash
python3 tests/compat.py --record localhost:9200
git diff --stat tests/golden.json
python3 tests/compat.py
```

Recording asks for every answer again. Look at the diff: only the new cases should have changed. If others did, find out why before you keep them. If the number of cases changed, update it in the README and the roadmap.

## 6. Clean up

Remove only the containers you started: `docker rm -f speir-es-9200 speir-es-9201 speir-es-9202`

When you report, say which fuzzers ran, with which seeds and how many requests, what differed, and what you didn't run.
