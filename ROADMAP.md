# Roadmap

The goal: point an app that uses Elasticsearch at Speir, change nothing else, and have it work. This page says how far off that is and what's missing.

## How close it is

Elasticsearch has a public set of REST tests: requests, each with the answer to expect. [`tests/parity.py`](tests/parity.py) plays the ones about searching, counting, records and index management against Speir. It leaves out the 724 about running a cluster, metrics and logs.

| Area | Tests | Same answer | Refused, with a clear error | Other error |
| --- | --- | --- | --- | --- |
| Searching | 652 | 409 | 226 | 17 |
| Counting (aggregations) | 641 | 523 | 112 | 6 |
| Records | 390 | 211 | 137 | 42 |
| Indexes, fields and aliases | 480 | 255 | 198 | 27 |
| Analyzers, languages and synonyms | 226 | 163 | 57 | 6 |
| Scripts and search templates | 613 | 344 | 195 | 74 |
| Processors | 200 | 150 | 50 | 0 |
| Vectors | 469 | 411 | 56 | 2 |
| **All** | **3,671** | **2,466 (67%)** | **1,031** | **174** |

**67% is not what most apps would notice.** These tests go for the corners, and one thing Speir doesn't have fails the whole test. For example, 381 of them are refused for the storage mode they make their index with, which is for logs and metrics. Speir's own comparison has the requests that ordinary apps send, and there it gives Elasticsearch's answer to 2,030 of 2,050 and refuses the other 20, five of which Elasticsearch refuses too. (This page used to count 2,669 tests. The ones about scripts, runtime fields, processors, and changing in bulk have been added since.)

The last column is differences that are known. In about half of them there is an error, as there should be, but worded another way: most of them are scripts that fail, for which the tests look for a line from Elasticsearch's log. 16 want a search to give up on a script after a second and say what it found until then. 8 want a record not to be found with the wrong `routing` in an index of several shards, of which Speir has one. A few close or delete indexes by a pattern, which Elasticsearch only allows with a setting that the tests turn on. 3 want an index to be made with synonyms it can't use, and then not to work. 2 count a record that was replaced as if it were still there. Most of the others are the words of an `explain`, the number of shards and numbers about the server. That rule stays, whatever gets added: **the same answer as Elasticsearch, or an error that says what's missing.**

## The steps

| | Step | What it adds | | Tests |
| --- | --- | --- | --- | --- |
| ✓ | **Small things many requests have** | `fields`, `docvalue_fields`, `_name`, `routing`, `?q=`, `filter_path`, `rest_total_hits_as_int`, `_field_caps`, `_validate/query`, `_explain`, `_stats`, open and close. In mappings: `copy_to`, `null_value`, `normalizer`, `dynamic_templates`, `ignore_malformed`, dots in names, and the types `scaled_float`, `half_float`, `unsigned_long`, `date_nanos`, `wildcard`, `flattened`, `alias`, `binary` | done | |
| ✓ | **Search features** | Highlighting, `query_string` and `simple_query_string`, `function_score`, "did you mean" and completion suggesters, `collapse`, `inner_hits`, `more_like_this`, `rescore`, span queries | done | |
| ✓ | **Reading and changing in bulk** | `scroll`, point in time, slices, `_update_by_query` (also to run a [processor](README.md#processors) again over what's saved), `_reindex`, `_tasks` | done | |
| ✓ | **Languages and synonyms** | Analyzers for 35 languages, synonyms and their API, n-grams, `html_strip`, 12 tokenizers and most token filters | done | |
| ✓ | **Several indexes, aliases and templates** | One search over several indexes or `logs-*`, aliases (to swap in a rebuilt index without a pause), index and component templates | done | |
| ✓ | **More counting** | Percentiles, `composite`, `top_hits`, `nested`, `extended_stats`, `date_range`, `significant_terms`, time zones, and those that work on other buckets, such as `derivative` and `bucket_sort` | done | |
| ✓ | **Maps, IP addresses and ranges** | `geo_point` and `geo_shape`, distances, boxes and shapes, `ip`, range fields, map grids | done | |
| ✓ | **Vectors** | `dense_vector` (whole numbers, rounded to a byte, half a byte or a bit), `knn` as a search, a query and with a filter, `sparse_vector`, `rank_feature`, `pinned`, and combining several kinds of search with `rrf` and `linear` | done | |
| ✓ | **Scripts** | Painless, for `script_score`, `script_fields`, scripted updates, aggregations, sorting and filters, runtime fields, stored scripts, and search templates | done | |
| ✓ | **Elasticsearch's own processors** | [Pipelines](README.md#processors) of `set`, `rename`, `grok`, `date` and 25 others, through `PUT /_ingest/pipeline`, for every way to save a record | done | |
| ✓ | **Nested objects, in full** | Text inside `nested`, `nested` inside `nested`, and `highlight` in `inner_hits` | done | |
| ✓ | **What fewer apps need** | `script` on mapped fields, `match_only_text`, `token_count`, `fielddata`, what `_source` leaves out, Elasticsearch's limits, hidden indexes, `_cat` tables, `_template`, `_cluster/settings` | done | |
| | Today: **an ordinary app can switch without changes** | | | 2,466 (67%) |

What's left is for apps that need that one thing.

Of the 1,024 tests that are refused, this is what they stop at first:

| What they ask for | Tests | |
| --- | --- | --- |
| Storage modes for logs and metrics, sorted indexes, data streams | 450 | [stays out](#what-stays-out) |
| The state and numbers of a cluster, its settings, other clusters, `profile` | 120 | mostly stays out |
| Statistics of words in scripts (`_termStats`) | 68 | not planned yet |
| Part of an answer when a search runs out of time | 48 | not planned yet |
| Many small things, such as `explain` in `_analyze` (26), `hdr` percentiles (20) and the other highlighters (17) | 338 | not planned yet |

Two of the steps cost more than the others. Vectors are large: a million of 384 numbers take 0.4 GB with each number rounded to a byte, and searching them quickly means that the system keeps that in memory (Speir's own memory hardly grows). Scripts run for every record they score. Both do nothing for an index that doesn't use them.

## What stays out

- **More than one server**: shards, replicas, settings about them, cross-cluster search. If one machine isn't enough, use Elasticsearch.
- **Metrics and logs at scale**: data streams, rollover, lifecycle policies, time series mode. These and Elasticsearch's space-saving storage modes are what 450 of the refused tests ask for.
- **Kibana**, ES|QL, SQL, EQL, machine learning, watches.
- **Users and roles.** API keys can already limit [who sees what](README.md#who-sees-what), and your app knows its users.
- **Snapshots to a repository.** [One file with everything](README.md#backups), made while it runs, does the same.

## Before 1.0

These aren't about Elasticsearch, but a stranger would miss them sooner than a map.

| | Work |
| --- | --- |
| ✓ A [backup](README.md#backups) you can make while it runs | done |
| ✓ Counting a field with [millions of different values](README.md#how-far-it-goes) without running out of memory | done |
| Two real apps running on it for a month. Nothing else finds what the tests don't. The recipe app Mealie is the first, since 2026-12-25, with 114,000 recipes | a month |

## Check the numbers

```bash
uv run --no-project --with pyyaml tests/parity.py           # the first table
uv run --no-project --with pyyaml tests/parity.py --why     # what the refused tests ask for, most common first
uv run --no-project --with pyyaml tests/parity.py --differs # the ones in the last column
```

The tests are Elastic's and aren't in this repository. The script downloads them (20 MB) from Elasticsearch 9.6.0.
