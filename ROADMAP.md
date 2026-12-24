# Roadmap

The goal: point an app that uses Elasticsearch at Speir, change nothing else, and have it work. This page says how far off that is, what's missing, and how much work each part takes.

## How close it is

Elasticsearch has a public set of REST tests: requests, each with the answer to expect. [`tests/parity.py`](tests/parity.py) plays the ones about searching, counting, records and index management against Speir. It leaves out the 724 about running a cluster, metrics and logs.

| Area | Tests | Same answer | Refused, with a clear error | Other error |
| --- | --- | --- | --- | --- |
| Searching | 655 | 15 | 640 | 0 |
| Counting (aggregations) | 641 | 1 | 640 | 0 |
| Records | 188 | 46 | 138 | 4 |
| Indexes, fields and aliases | 481 | 15 | 458 | 8 |
| Synonyms, scripts and pipelines | 81 | 0 | 81 | 0 |
| Vectors | 485 | 0 | 485 | 0 |
| **All** | **2,531** | **77 (3%)** | **2,442** | **12** |

**3% is less than most apps would notice.** These tests go for the corners, and one thing Speir doesn't have fails the whole test. For example, 572 of them send the parameter `rest_total_hits_as_int`, which only old apps use. Speir's own comparison has the requests that ordinary apps send, and there it gives Elasticsearch's answer to 319 of 357 and refuses the other 38, two of which Elasticsearch refuses too.

The number that matters most is the one that isn't in the table: no test got a wrong answer that looked right. The 12 in the last column are errors with another wording, or an error where Elasticsearch has an answer. That rule stays, whatever gets added: **the same answer as Elasticsearch, or an error that says what's missing.**

## The steps

The last column counts the tests that ask for nothing beyond that step and the ones before it. It's a forecast of how many could pass, from reading what each test uses.

| | Step | What it adds | Work | Tests |
| --- | --- | --- | --- | --- |
| | Today | | | 77 (3%) |
| 1 | **Small things many requests have** | `fields`, `docvalue_fields`, `_name`, `routing`, `?q=`, `filter_path`, `rest_total_hits_as_int`, `_field_caps`, `_validate/query`, `_explain`, `_stats`, open and close. In mappings: `copy_to`, `null_value`, `normalizer`, `dynamic_templates`, `ignore_malformed`, dots in names, and the types `scaled_float`, `half_float`, `unsigned_long`, `date_nanos`, `wildcard`, `flattened`, `alias`, `binary` | 2 to 3 hours | 386 (15%) |
| 2 | **Several indexes, aliases and templates** | One search over several indexes or `logs-*`, aliases (to swap in a rebuilt index without a pause), index and component templates | 2 to 3 hours | 775 (31%) |
| 3 | **Search features** | Highlighting, `query_string` and `simple_query_string`, `function_score`, "did you mean" and completion suggesters, `collapse`, `inner_hits`, `more_like_this`, `rescore`, span queries | 4 to 6 hours | 852 (34%) |
| 4 | **Reading and changing in bulk** | `scroll`, point in time, `_update_by_query` (also to run a [processor](README.md#processors) again over what's saved), `_reindex` | 1 to 2 hours | 884 (35%) |
| 5 | **Languages and synonyms** | Synonyms and their API, n-grams, stemming and stop words for other languages than English, `html_strip`, more tokenizers | 1 to 2 hours | 949 (37%) |
| 6 | **More counting** | Percentiles, `composite`, `top_hits`, `nested`, `extended_stats`, `date_range`, `significant_terms`, and those that work on other buckets, such as `derivative` and `bucket_sort` | 2 to 3 hours | 1,220 (48%) |
| | **An ordinary app can switch without changes** | | **12 to 19 hours** | |
| 7 | **Maps, IP addresses and ranges** | `geo_point`, distances, boxes and shapes, `ip`, range fields, map grids | 3 to 4 hours | 1,533 (61%) |
| 8 | **Vectors** | `dense_vector`, `knn`, combining both kinds of search | 2 to 4 hours | 1,942 (77%) |
| 9 | **Scripts** | The common part of Painless, for `script_score`, scripted updates and runtime fields. Search templates | 3 to 5 hours | 2,091 (83%) |
| 10 | **Elasticsearch's own processors** | `set`, `rename`, `grok`, `date` and so on, through `PUT /_ingest/pipeline` | 1 to 2 hours | 2,101 (83%) |
| | **Everything that fits a small server** | | **21 to 34 hours** | |

The hours are for Claude Code, which [wrote Speir](README.md#built-with-ai), working on its own: writing the code, comparing it with a real Elasticsearch, and fixing what differs. They're based on what earlier parts took. Nested objects and ordered intervals, checked with 18,000 random searches, took 50 minutes for about 400 lines. API keys and processors, which have less to compare, took 10 minutes for about 500. Reviewing it and trying it with real apps comes on top.

**Steps 1 to 6 are what "drop-in" means for most apps**, in the order that unlocks the most. 1 and 2 are first because almost every other test needs something from them. A single thing can be taken out of its step: highlighting alone is about an hour, and so are aliases.

Two of the later steps cost memory, which is what Speir is for. Vectors are large: a million of 768 numbers is 3 GB, or 0.8 GB when each number is rounded to a byte, and searching them quickly means keeping them in memory. Scripts run for every record they score. Both would do nothing for an index that doesn't use them.

## What stays out

- **More than one server**: shards, replicas, cluster settings, cross-cluster search. If one machine isn't enough, use Elasticsearch.
- **Metrics and logs at scale**: data streams, rollover, lifecycle policies, time series mode. These and Elasticsearch's space-saving storage modes are most of the 430 tests that no step reaches.
- **Kibana**, ES|QL, SQL, EQL, machine learning, watches.
- **Users and roles.** API keys can already limit [who sees what](README.md#who-sees-what), and your app knows its users.
- **Snapshots to a repository.** Copying the data folder does the same. Doing that without stopping the server is on the list below.

## Before 1.0

These aren't about Elasticsearch, but a stranger would miss them sooner than step 6.

| | Work |
| --- | --- |
| Images for x86-64 and arm64 to pull, and the library on npm, both built by GitHub Actions | 1 hour |
| A backup you can make while it runs | 1 hour |
| Counting a field with millions of different values without running out of memory | 1 hour |
| A promise that a new version opens the old one's data, with a test for it | 1 hour |
| Two real apps running on it for a month. Nothing else finds what the tests don't | a month |

## Check the numbers

```bash
uv run --no-project --with pyyaml tests/parity.py           # the first table
uv run --no-project --with pyyaml tests/parity.py --why     # what the refused tests ask for, most common first
uv run --no-project --with pyyaml tests/parity.py --differs # the ones in the last column
```

The tests are Elastic's and aren't in this repository. The script downloads them (20 MB) from Elasticsearch 9.6.0.
