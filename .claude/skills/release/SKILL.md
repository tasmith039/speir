---
name: release
description: Prepare and publish a new version of Speir, as a Docker image on ghcr.io and the Node.js library on npm. Use when asked to make a release, publish a version, write release notes, or check whether main is ready for one.
---

# Release Speir

Publishing a release on GitHub starts `.github/workflows/release.yml`. It tests, builds and publishes the Docker image for Intel and ARM, and then the npm package. The tag decides the version, so don't change it in `Cargo.toml` or `package.json`.

**A version on npm is there forever.** Do steps 1 to 4, then show the person the notes and what was checked, and publish only after they say yes to this version. An earlier yes doesn't count.

## 1. Is main ready?

```bash
git fetch --tags && git status -sb
gh run list --workflow Tests --branch main --limit 3
gh release list --limit 3
```

Everything has to be committed and pushed, and the tests passed for the newest commit that isn't only about `.md` files (those don't start them).

## 2. What GitHub doesn't test

```bash
cargo build --release
python3 tests/backup.py
python3 tests/ranks.py
uv run --no-project --with 'elasticsearch==9.*' tests/clients.py
uv run --no-project --with pyyaml tests/parity.py
```

Then run every fuzzer against a real Elasticsearch, with the [compare-elasticsearch](../compare-elasticsearch/SKILL.md) skill. If the numbers from `parity.py` or `compat.py` changed, update them in `README.md` and `ROADMAP.md`.

### If `FORMAT` went up

If `FORMAT` in `src/mapping.rs` is higher than in the last release (`git grep -h -o -E 'FORMAT: u64 = [0-9]+' v0.4.0 -- src/mapping.rs`, with its tag), the upgrade test needs data that the last release wrote. Start that one on an empty folder, write to it, kill it at once so that the last records are only in the log, and pack the folder. Here for 0.4.0:

```bash
DATA=$(mktemp -d)
docker run -d --name speir-data -p 127.0.0.1:9300:9200 -v "$DATA:/data" ghcr.io/tasmith039/speir:0.4.0
python3 tests/upgrade.py --write localhost:9300 && docker kill speir-data
docker rm speir-data
tar czf tests/data/0.4.0.tar.gz -C "$DATA" .
python3 tests/upgrade.py
```

Commit that file if the test passes. The test also compares scores, which only agree when the new version rebuilds the index. In one that isn't rebuilt, deleted records still count in the scores. So if it fails, see what differs. Scores can, and with them the records that a `min_score` or a `top_hits` picks. A record that's missing or changed is always a bug, and so is another total that's still there after a `_forcemerge` of the old data.

## 3. Choose the version

Before 1.0, new features or a changed behavior raise the middle number, and only fixes raise the last one. A tag like `v0.5.0-beta.1` is published as `next`, not `latest`.

## 4. Write the notes

Read `git log $(git describe --tags --abbrev=0)..HEAD` and the last notes: `gh release view`. Write for people who use Speir, not about the code:

- One or two sentences on what this version is about.
- **New**, **Fixed** and **What works differently**. Leave out the ones with nothing in them.
- **Updating**: whether it converts the data, and whether earlier versions can still open it afterwards. If they can't, tell people in bold to keep a copy of the data folder. End with the `docker pull` and `npm install` commands for this version.

To try the whole workflow without publishing: `gh workflow run Release`. That uses GitHub's servers, so ask first.

## 5. Publish, after a yes

```bash
gh release create v0.5.0 --target "$(git rev-parse origin/main)" --title v0.5.0 --notes-file NOTES
gh run list --workflow Release --limit 1
```

Add `--prerelease` for a beta. If a job fails before npm, fix it and make a new version; don't move a tag that people may have used.

## 6. Check it

```bash
gh run watch
docker buildx imagetools inspect ghcr.io/tasmith039/speir:0.5.0    # amd64 and arm64
npm view @sneakykiwi/speir version    # shows the new one a few minutes later
```

Updating servers that run Speir isn't part of a release.
