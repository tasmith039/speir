# Roadmap

The goal: point an app that uses Elasticsearch at Speir, change nothing else, and have it work. This page says how far off that is, what's missing, and how much work each part takes.

## How close it is

Elasticsearch has a public set of REST tests: requests, each with the answer to expect. [`tests/parity.py`](tests/parity.py) plays the ones about searching, counting, records and index management against Speir. It leaves out the 724 about running a cluster, metrics and logs.

| Area | Tests | Same answer | Refused, with a clear error | Other error |
| --- | --- | --- | --- | --- |
| Searching | 653 | 240 | 402 | 11 |
| Counting (aggregations) | 641 | 413 | 222 | 6 |
| Records | 188 | 80 | 95 | 13 |
| Indexes, fields and aliases | 480 | 195 | 263 | 22 |
| Analyzers and languages | 161 | 102 | 56 | 3 |
| Synonym sets, scripts and pipelines | 77 | 57 | 17 | 3 |
| Vectors | 469 | 366 | 101 | 2 |
| **All** | **2,669** | **1,453 (54%)** | **1,156** | **60** |

**54% is not what most apps would notice.** These tests go for the corners, and one thing Speir doesn't have fails the whole test. For example, 177 of them are refused for the storage mode they make their index with, which is for logs and metrics. Speir's own comparison has the requests that ordinary apps send, and there it gives Elasticsearch's answer to 1,285 of 1,311 and refuses the other 26, five of which Elasticsearch refuses too.

The last column is differences that are known: 8 tests want a record not to be found with the wrong `routing` in an index of several shards, of which Speir has one. 4 delete indexes by a pattern, which Elasticsearch only allows with a setting that the tests turn on. 3 want an index to be made with synonyms it can't use, and then not to work. 2 expect words that are equally significant in another order, and 1 counts a record that was replaced as if it were still there. The others are errors with another wording, or numbers about the server. That rule stays, whatever gets added: **the same answer as Elasticsearch, or an error that says what's missing.**

## The steps

The last column says how many of the refused tests stop at something from that step. Some of them stop again at the next thing they need, so it's the most that a step can add. (This page used to have a forecast from reading what each test uses. It said 2,042 for the last finished step, and there are 1,453.)

| | Step | What it adds | Work | Tests |
| --- | --- | --- | --- | --- |
| ✓ | **Small things many requests have** | `fields`, `docvalue_fields`, `_name`, `routing`, `?q=`, `filter_path`, `rest_total_hits_as_int`, `_field_caps`, `_validate/query`, `_explain`, `_stats`, open and close. In mappings: `copy_to`, `null_value`, `normalizer`, `dynamic_templates`, `ignore_malformed`, dots in names, and the types `scaled_float`, `half_float`, `unsigned_long`, `date_nanos`, `wildcard`, `flattened`, `alias`, `binary` | done | |
| ✓ | **Search features** | Highlighting, `query_string` and `simple_query_string`, `function_score`, "did you mean" and completion suggesters, `collapse`, `inner_hits`, `more_like_this`, `rescore`, span queries | done | |
| ✓ | **Reading and changing in bulk** | `scroll`, point in time, slices, `_update_by_query` (also to run a [processor](README.md#processors) again over what's saved), `_reindex`, `_tasks` | done | |
| ✓ | **Languages and synonyms** | Analyzers for 35 languages, synonyms and their API, n-grams, `html_strip`, 12 tokenizers and most token filters | done | |
| ✓ | **Several indexes, aliases and templates** | One search over several indexes or `logs-*`, aliases (to swap in a rebuilt index without a pause), index and component templates | done | |
| ✓ | **More counting** | Percentiles, `composite`, `top_hits`, `nested`, `extended_stats`, `date_range`, `significant_terms`, time zones, and those that work on other buckets, such as `derivative` and `bucket_sort` | done | |
| ✓ | **Maps, IP addresses and ranges** | `geo_point` and `geo_shape`, distances, boxes and shapes, `ip`, range fields, map grids | done | |
| ✓ | **Vectors** | `dense_vector` (whole numbers, rounded to a byte, half a byte or a bit), `knn` as a search, a query and with a filter, `sparse_vector`, `rank_feature`, `pinned`, and combining several kinds of search with `rrf` and `linear` | done | |
| | Today: **an ordinary app can switch without changes** | | | 1,453 (54%) |
| 1 | **Scripts** (started) | The common part of Painless, for `script_score`, scripted updates and runtime fields. Search templates | 2 to 4 hours | about 130 |
| 2 | **Elasticsearch's own processors** | `set`, `rename`, `grok`, `date` and so on, through `PUT /_ingest/pipeline` | 1 to 2 hours | 12 |
| | **Everything that fits a small server** | | **3 to 6 hours** | |

The hours are for Claude Code, which [wrote Speir](README.md#built-with-ai), working on its own: writing the code, comparing it with a real Elasticsearch, and fixing what differs. They're based on what earlier parts took. Reviewing it and trying it with real apps comes on top.

What's left is for apps that need that one thing. A single thing can be taken out of its step.

Few tests wait for these two steps, but apps do use them. Of the 1,156 tests that are refused, this is what the others stop at first:

| What they ask for | Tests | |
| --- | --- | --- |
| Storage modes for logs and metrics, sorted indexes, data streams | 367 | [stays out](#what-stays-out) |
| `doc_values` on `binary` and `text` fields | 122 | not planned yet |
| Cluster settings, `_cat`, old templates (`_template`), `profile` | 116 | mostly stays out |
| `nested` fields inside other `nested` fields | 55 | not planned yet |
| Many small things, such as `match_only_text`, `hdr` percentiles, `explain` in `_analyze` and single index settings | about 350 | not planned yet |

Two of the steps cost more than the others. Vectors are large: a million of 384 numbers take 0.4 GB with each number rounded to a byte, and searching them quickly means that the system keeps that in memory (Speir's own memory hardly grows). Scripts run for every record they score. Both do nothing for an index that doesn't use them.

## What stays out

- **More than one server**: shards, replicas, cluster settings, cross-cluster search. If one machine isn't enough, use Elasticsearch.
- **Metrics and logs at scale**: data streams, rollover, lifecycle policies, time series mode. These and Elasticsearch's space-saving storage modes are what 367 of the refused tests ask for.
- **Kibana**, ES|QL, SQL, EQL, machine learning, watches.
- **Users and roles.** API keys can already limit [who sees what](README.md#who-sees-what), and your app knows its users.
- **Snapshots to a repository.** Copying the data folder does the same. Doing that without stopping the server is on the list below.

## Before 1.0

These aren't about Elasticsearch, but a stranger would miss them sooner than a map.

| | Work |
| --- | --- |
| A backup you can make while it runs | 1 hour |
| Counting a field with millions of different values without running out of memory | 1 hour |
| Two real apps running on it for a month. Nothing else finds what the tests don't | a month |

## Check the numbers

```bash
uv run --no-project --with pyyaml tests/parity.py           # the first table
uv run --no-project --with pyyaml tests/parity.py --why     # what the refused tests ask for, most common first
uv run --no-project --with pyyaml tests/parity.py --differs # the ones in the last column
```

The tests are Elastic's and aren't in this repository. The script downloads them (20 MB) from Elasticsearch 9.6.0.
