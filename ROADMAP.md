# Roadmap

The goal: point an app that uses Elasticsearch at Speir, change nothing else, and have it work. This page says how far off that is, what's missing, and how much work each part takes.

## How close it is

Elasticsearch has a public set of REST tests: requests, each with the answer to expect. [`tests/parity.py`](tests/parity.py) plays the ones about searching, counting, records and index management against Speir. It leaves out the 724 about running a cluster, metrics and logs.

| Area | Tests | Same answer | Refused, with a clear error | Other error |
| --- | --- | --- | --- | --- |
| Searching | 653 | 126 | 522 | 5 |
| Counting (aggregations) | 641 | 40 | 599 | 2 |
| Records | 188 | 71 | 106 | 11 |
| Indexes, fields and aliases | 481 | 30 | 447 | 4 |
| Analyzers and languages | 161 | 100 | 58 | 3 |
| Synonym sets, scripts and pipelines | 77 | 57 | 17 | 3 |
| Vectors | 485 | 6 | 474 | 5 |
| **All** | **2,686** | **430 (16%)** | **2,223** | **33** |

**16% is not what most apps would notice.** These tests go for the corners, and one thing Speir doesn't have fails the whole test. For example, 238 of them search every index at once, and 427 are refused for the vector field they make first. Speir's own comparison has the requests that ordinary apps send, and there it gives Elasticsearch's answer to 626 of 653 and refuses the other 27, four of which Elasticsearch refuses too.

The last column is differences that are known: 8 tests want a record not to be found with the wrong `routing` in an index of several shards, of which Speir has one. 5 expect a list of 128 or more decimals to become a vector. 3 want an index to be made with synonyms it can't use, and then not to work. The others are errors with another wording, or numbers about the server. That rule stays, whatever gets added: **the same answer as Elasticsearch, or an error that says what's missing.**

## The steps

The last column counts the tests that ask for nothing beyond that step and the ones before it. It's a forecast of how many could pass, from reading what each test uses. It's too high: the last two finished steps passed 69 of the 97 tests forecast for them, because tests also want details that don't show from reading them.

| | Step | What it adds | Work | Tests |
| --- | --- | --- | --- | --- |
| ✓ | **Small things many requests have** | `fields`, `docvalue_fields`, `_name`, `routing`, `?q=`, `filter_path`, `rest_total_hits_as_int`, `_field_caps`, `_validate/query`, `_explain`, `_stats`, open and close. In mappings: `copy_to`, `null_value`, `normalizer`, `dynamic_templates`, `ignore_malformed`, dots in names, and the types `scaled_float`, `half_float`, `unsigned_long`, `date_nanos`, `wildcard`, `flattened`, `alias`, `binary` | done | |
| ✓ | **Search features** | Highlighting, `query_string` and `simple_query_string`, `function_score`, "did you mean" and completion suggesters, `collapse`, `inner_hits`, `more_like_this`, `rescore`, span queries | done | |
| ✓ | **Reading and changing in bulk** | `scroll`, point in time, slices, `_update_by_query` (also to run a [processor](README.md#processors) again over what's saved), `_reindex`, `_tasks` | done | |
| ✓ | **Languages and synonyms** | Analyzers for 35 languages, synonyms and their API, n-grams, `html_strip`, 12 tokenizers and most token filters | done | |
| | Today | | | 430 (16%) |
| 1 | **Several indexes, aliases and templates** | One search over several indexes or `logs-*`, aliases (to swap in a rebuilt index without a pause), index and component templates | 2 to 3 hours | 1,049 (39%) |
| 2 | **More counting** | Percentiles, `composite`, `top_hits`, `nested`, `extended_stats`, `date_range`, `significant_terms`, and those that work on other buckets, such as `derivative` and `bucket_sort` | 2 to 3 hours | 1,320 (49%) |
| | **An ordinary app can switch without changes** | | **4 to 6 hours** | |
| 3 | **Maps, IP addresses and ranges** | `geo_point`, distances, boxes and shapes, `ip`, range fields, map grids | 3 to 4 hours | 1,633 (61%) |
| 4 | **Vectors** | `dense_vector`, `knn`, combining both kinds of search | 2 to 4 hours | 2,042 (76%) |
| 5 | **Scripts** | The common part of Painless, for `script_score`, scripted updates and runtime fields. Search templates | 3 to 5 hours | 2,191 (82%) |
| 6 | **Elasticsearch's own processors** | `set`, `rename`, `grok`, `date` and so on, through `PUT /_ingest/pipeline` | 1 to 2 hours | 2,201 (82%) |
| | **Everything that fits a small server** | | **13 to 21 hours** | |

The hours are for Claude Code, which [wrote Speir](README.md#built-with-ai), working on its own: writing the code, comparing it with a real Elasticsearch, and fixing what differs. They're based on what earlier parts took. The four finished steps were forecast at 8 to 13 hours and took under 8. Reviewing it and trying it with real apps comes on top.

**Steps 1 and 2 are what's left of "drop-in" for most apps.** 1 is first because many other tests need something from it. A single thing can be taken out of its step: aliases alone are about an hour.

Two of the later steps cost memory, which is what Speir is for. Vectors are large: a million of 768 numbers is 3 GB, or 0.8 GB when each number is rounded to a byte, and searching them quickly means keeping them in memory. Scripts run for every record they score. Both would do nothing for an index that doesn't use them.

## What stays out

- **More than one server**: shards, replicas, cluster settings, cross-cluster search. If one machine isn't enough, use Elasticsearch.
- **Metrics and logs at scale**: data streams, rollover, lifecycle policies, time series mode. These and Elasticsearch's space-saving storage modes are most of the 485 tests that no step reaches.
- **Kibana**, ES|QL, SQL, EQL, machine learning, watches.
- **Users and roles.** API keys can already limit [who sees what](README.md#who-sees-what), and your app knows its users.
- **Snapshots to a repository.** Copying the data folder does the same. Doing that without stopping the server is on the list below.

## Before 1.0

These aren't about Elasticsearch, but a stranger would miss them sooner than step 3.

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
