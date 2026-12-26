# Speir

*Speir* (say "speer") is Scots for "to ask", from an Old English word for following a track.

A small search server for apps with up to about 5 million records, which it searches in 256 MB of memory. It speaks a strict subset of the Elasticsearch API, so the official clients work with it, and it needs a fraction of the memory.
One Rust program built on [Tantivy](https://github.com/quickwit-oss/tantivy) (MIT), about 37,000 lines, 3,700 of them stemmers for languages.

- **[Benchmarks](BENCHMARKS.md)**: memory and speed at every 250,000 records up to 5 million, for different sizes and kinds of records.
- **[Roadmap](ROADMAP.md)**: what's missing before it can replace Elasticsearch without changing an app, and how much work that is.
- **[Who sees what](#who-sees-what)**: API keys that find only some of the records.
- **[Processors](#processors)**: change records while saving them, or make them from files such as Outlook messages.
- **[Backups](#backups)**: one file with everything, made while it runs.
- **[Built with AI](#built-with-ai)**: who wrote it, and the thinking behind that.

**Young.** It passes the tests below, and since December 2026 the recipe app Mealie searches 114,000 recipes with it, on one home server. Keep your data somewhere you can index it from again. A new version opens the data of the ones before it.

```bash
docker run -d --name speir -p 127.0.0.1:9200:9200 -v speir:/data --memory 512m ghcr.io/tasmith039/speir
```

```bash
curl -H 'content-type: application/json' 'localhost:9200/books/_doc/1?refresh=true' -XPUT -d '{"title": "The Left Hand of Darkness", "year": 1969}'
curl -H 'content-type: application/json' localhost:9200/books/_search -d '{"query": {"match": {"title": {"query": "drakness", "fuzziness": "AUTO"}}}}'
```

The image is for Intel and ARM. To build it yourself: `docker build -t speir .`, or without Docker `cargo run --release` (Rust 1.88+).

From Node.js, with [its own small library](node/README.md), `npm install @sneakykiwi/speir`:

```ts
const books = new Speir().index<Book>('books', { title: 'text', genre: 'keyword', year: 'integer' });
await books.put('1', { title: 'The Left Hand of Darkness', genre: 'Science Fiction', year: 1969 });
await books.search({ text: 'drakness', where: { year: { gte: 1960 } }, sort: '-year', counts: ['genre'] });
```

## Examples

**[Try the demo](https://speir-demo.tsmith.workers.dev)**: search 3 million made-up records of a small building company, and look at its files in the browser. It's [examples/files](examples/files), and nobody can change anything in it.

New to search? The demo has three animations of half a minute each: [how words are found](https://speir-demo.tsmith.workers.dev/#words), [what comes first](https://speir-demo.tsmith.workers.dev/#ranking), and [finding by meaning](https://speir-demo.tsmith.workers.dev/#vectors).

`examples/run.py` loads 22 products and runs ten searches on them, from simple to complex. Each one is a file you can also send with `curl`. The times are from 5 million generated records with 256 MB of memory.

| | The person | Uses | Median | 19 in 20 within |
| --- | --- | --- | --- | --- |
| [1](examples/01-all-words.json) | wants both words in the title | `match` with `operator: and` | 1 ms | 14 ms |
| [2](examples/02-typos.json) | misspells them | `fuzziness: AUTO` | 21 ms | 27 ms |
| [3](examples/03-as-you-type.json) | sees results while typing | `match_bool_prefix` | 2 ms | 3 ms |
| [4](examples/04-filters-and-sort.json) | narrows by category, price and stock, cheapest first | `bool` filters, `range`, `sort` | 7 ms | 76 ms |
| [5](examples/05-title-counts-more.json) | searches everywhere, but the title counts more and plurals match | `multi_match` with `title^3`, `english` analyzer | 4 ms | 8 ms |
| [6](examples/06-phrase-without.json) | wants a near-exact phrase without certain words | `match_phrase` with `slop`, `must_not` | 3 ms | 5 ms |
| [7](examples/07-preferences.json) | gets in-stock, well-rated and recent items first, with nothing hidden | `should` with boosts, date math | 42 ms | 47 ms |
| [8](examples/08-endless-scrolling.json) | scrolls on and on, newest first | `sort` with `search_after` | 6 ms | 12 ms |
| [9](examples/09-sidebar-with-counts.json) | picks a category while the sidebar still counts the others | `post_filter`, nested `aggs` | 10 ms | 21 ms |
| [10](examples/10-monthly-report.json) | reads a monthly report on what matches | `date_histogram`, `stats`, `cardinality`, `terms` | 16 ms | 33 ms |

Keep reports like number 10 tied to a search. Over every record they take longer the more there are; see [the benchmarks](BENCHMARKS.md).

| Setting | Default | |
| --- | --- | --- |
| `SPEIR_LISTEN` | `127.0.0.1:9200` | `0.0.0.0:9200` in the Docker image |
| `SPEIR_DATA` | `data` | `/data` in the image. To back it up, stop the server and copy the folder |
| `SPEIR_PASSWORD` | none | Turns on basic auth and API keys. Without it, anyone who can reach the port can read and delete everything |
| `SPEIR_USERNAME` | `elastic` | |
| `SPEIR_PROCESSORS` | none | [Processors](#processors) and where they are: `outlook=http://outlook:8080/,pdf=http://pdf:8080/` |
| `SPEIR_PROCESSOR_TIMEOUT` | `60` | How many seconds a processor gets for up to 100 records |

## Who sees what

An API key can be limited to some of the records in an index. Whoever uses it finds only those, in searches, counts, aggregations and reads by id. A record outside the limit gives the same answer as one that was never saved.

```bash
curl -u elastic:$SPEIR_PASSWORD -H 'content-type: application/json' localhost:9200/_security/api_key -d '{
  "name": "Ann", "expiration": "12h",
  "role_descriptors": { "reader": { "indices": [{ "names": ["mail"], "privileges": ["read"], "query": { "term": { "people": "ann@example.com" } } }] } }
}'
# {"id": "…", "encoded": "…", …}
curl -H 'Authorization: ApiKey <encoded>' localhost:9200/mail/_search
```

These are Elasticsearch's own requests for document level security, so its clients work with them. `query` takes every query Speir has. Without it, a key sees all of the index, and `privileges` can also have `write`, `create_index`, `view_index_metadata`, `monitor`, `manage` and `all`. `names` can have a `*`.

- Your app makes the key when someone logs in. Speir doesn't know about users, so the app says what each of them may see.
- A limited key can't write. Overwriting a hidden record would show that it exists.
- As in Elasticsearch, scores are worked out over all the records, so they can hint at how common a word is in the hidden ones. Leave scores out of what you show if that matters.
- Keys need `SPEIR_PASSWORD`, and only the password can make them. `_keys.json` in the data folder has a hash of each, never the key itself.
- Use HTTPS in front of Speir if keys or passwords cross a network you don't trust.

## Processors

What's saved can go through a pipeline first: a list of steps that change the record, as in Elasticsearch.

```bash
curl -XPUT -H 'content-type: application/json' 'localhost:9200/_ingest/pipeline/access' -d '{"processors": [
  {"grok": {"field": "line", "patterns": ["%{COMMONAPACHELOG}"]}},
  {"date": {"field": "timestamp", "formats": ["dd/MMM/yyyy:HH:mm:ss Z"]}},
  {"remove": {"field": ["line", "timestamp"]}}]}'
curl -XPUT -H 'content-type: application/json' 'localhost:9200/log/_doc/1?pipeline=access' -d '{"line": "10.0.0.1 - - [10/Oct/2025:13:55:36 -0700] \"GET /a.gif HTTP/1.0\" 200 2326"}'
```

- **The steps:** append, bytes, convert, csv, date, dissect, dot_expander, drop, fail, foreach, grok, gsub, html_strip, join, json, kv, lowercase, pipeline, remove, rename, script, set, sort, split, terminate, trim, uppercase, uri_parts and urldecode, with `if`, `ignore_failure` and `on_failure`. Elasticsearch's others, such as `geoip`, `user_agent` and `enrich`, are errors.
- **Where:** `?pipeline=` on `_doc`, `_create`, `_bulk`, `_update_by_query` and `_reindex`. Or `default_pipeline` and `final_pipeline` in the settings of an index or template, for everything that's saved in it, also by `_update`.
- **Try one:** `POST /_ingest/pipeline/_simulate` shows what it makes of a record, and with `?verbose` what each step does.

### Your own

A processor can also be a small program of yours that turns what was sent into the record to save: an Outlook message into its text and HTML, or a PDF into its words. It runs beside Speir and speaks HTTP, so it can be written in anything, and a damaged file that crashes it doesn't touch the server.

```bash
SPEIR_PROCESSORS=outlook=http://localhost:8080/ speir
curl -XPUT -H 'content-type: application/json' 'localhost:9200/mail/_doc/1?pipeline=outlook' -d '{"data": "0M8R4KGxGuE…"}'
```

Speir posts `{"pipeline": "outlook", "docs": [{"_index": "mail", "_id": "1", "_source": {"data": "…"}}]}` to it, with up to 100 records or 16 MB at a time. It expects one answer for each, in the same order: `{"docs": [{"_source": {…}}]}`, or `{"error": {"reason": "…"}}` for a record it can't handle. That record isn't saved, and whoever sent it gets the reason.

**[examples/files](examples/files) is a complete one**: drop files on a page, or give it links to them, then search and read them in the browser. It knows Outlook and other email, PDF, Word, PowerPoint, Excel, CAD drawings, 3D parts and prints, pictures, calendars, contacts and anything that's text, and old Office files with LibreOffice. It uses the [helper for Node.js](node/README.md#turn-files-into-records).

- To clients it's a pipeline like the others, so it works in the same places, and `_simulate` shows what it makes of a record.
- Which programs there are is set when Speir starts, not with a request, so nobody can use it to call other addresses.
- It runs before a record is saved. A search never finds one that's half done, and saving waits for it. Searches don't.

## Backups

```bash
curl -fO -J localhost:9200/_backup
```

This saves everything as one file, such as `speir-2026-12-25-180000.tar`: all indexes as they are at that moment, with their settings, aliases, templates, synonyms, scripts, pipelines and API keys. Speir goes on searching and saving meanwhile. It takes no more space on its disk than the files that are replaced until the download is done.

To restore it, unpack it into an empty data folder and start Speir on that:

```bash
docker run --rm -i -v speir-new:/data busybox tar x -C /data < speir-2026-12-25-180000.tar
```

- With a password, it needs that or an API key without limits. The file has every record in it, so keep it as safe as the server.
- If the download is cut off, `curl` says so. Such a file is no backup.
- This isn't Elasticsearch's `_snapshot`, which saves to a repository.

## Vectors

A vector is a list of numbers that says what a text or a picture is about. You make them with a model of your choice; Speir finds the ones that are closest to another one, alone or together with ordinary search.

```bash
curl -X PUT localhost:9200/notes -H 'content-type: application/json' -d '{"mappings": {"properties": {
  "text": {"type": "text"}, "about": {"type": "dense_vector", "dims": 3, "similarity": "cosine"}}}}'
curl -X PUT 'localhost:9200/notes/_doc/1?refresh=true' -H 'content-type: application/json' -d '{"text": "a red fox", "about": [0.9, 0.1, 0.3]}'

# The closest ones, and with "rrf" the best of both lists: by meaning and by words.
curl localhost:9200/notes/_search -H 'content-type: application/json' -d '{"retriever": {"rrf": {"retrievers": [
  {"knn": {"field": "about", "query_vector": [1, 0, 0.2], "k": 10, "num_candidates": 100}},
  {"standard": {"query": {"match": {"text": "fox"}}}}]}}}'
```

**It always finds the real closest ones.** Elasticsearch follows a graph that leads to most of them, and by default keeps the numbers in fewer bits and estimates the scores. Speir looks at every vector, first in a rough form of one byte per number that shows which can't be close enough. Out of a million vectors of 384 numbers it takes 8 ms to find the closest 10 on a laptop with 8 cores, and 5 ms among the tenth of them that a filter leaves. There's no graph to build, so loading them took a minute.

That rough form has to fit in the memory that's free for the system's file cache to be that fast: 0.4 GB for this example, 0.8 GB for a million vectors of 768 numbers. An index without vectors needs none of it.

## Against the others

1 million generated product records (506 MB), in Docker on an M2 MacBook Air, one engine at a time. Memory is what `docker stats` shows. Times are the median in milliseconds.

| | Speir | Elasticsearch 9.6 (512 MB heap) | Typesense 30.2 | SeaSearch 1.0.9 |
| --- | --- | --- | --- | --- |
| Memory, searching | **62 MB** | 950 MB | 1,118 MB | 61 MB |
| Memory, peak while loading | **337 MB** | 1,236 MB | 1,115 MB | 546 MB |
| Loading | 22 s | **19 s** | 72 s | 818 s |
| Disk | 518 MB | **448 MB** | 1,151 MB | 2,319 MB |
| One word | **1.0** | 1.7 | 2.7 | 4.8 |
| Word + 3 filters + sort | **2.3** | **2.3** | 76 | 90 |
| One typo | **1.8** | **1.8** | 2.6 | 4.3 |
| Counts by category and brand, all records | **13** | 16 | 448 | 436 |

With `--memory 128m` it still searches and takes steady updates on 1 million records at the same speed. Give it `512m` for bulk loading: with `256m` it ran out of memory after 750,000 records when it was also being searched (nothing was lost).

## How far it goes

`bench/stress.py` adds 150,000 records at a time and times every kind of search after each step. "Too slow" is when 1 in 20 searches takes over 100 ms, three steps in a row.

| | 1 GB of memory | 256 MB of memory |
| --- | --- | --- |
| Counts over every record | 9 million records | 5 million |
| Word + filters + sort, the slowest ordinary search | about 23 million (estimate; 94 ms at 20 million) | 18 million |
| One word | 14 ms at 20 million | 23 ms at 20 million |

![Search time as records are added](bench/results/stress.png)

Searches during a big import are slower: 1 in 20 took over 100 ms in some steps from 450,000 records on, and in nearly every step from 5.7 million. Adding 150,000 records took 3 to 5 seconds at every size, plus up to a minute of merging files afterwards. The test ended at 20.1 million records because the disk was full. Allow about 0.5 GB of disk per million records, and a few GB spare for merging.

Counting a field with millions of different values (`terms`, `cardinality`, `rare_terms`, `multi_terms`) doesn't keep them all in memory. With 3 million different ones, words took 10 MB, numbers 65 MB and combinations of two fields up to 90 MB, each in 0.3 to 1.2 seconds. `significant_terms` and `cardinality` of ranges do need theirs at once, and give an error when there are more than a million (for `significant_terms`, only those with at least `min_doc_count` records count).

## Something harder: layers in order

An app that finds cakes by their layers ("a gluten-free sponge, then somewhere above it a lemon filling") and counts what could go in every gap. It needs `intervals` across three lists that line up, `nested` product attributes, and `filters` with a bucket per choice, dozens of searches per request. Its own 16 acceptance tests pass on both engines without changing the app, and 500 random requests over 1 million cakes gave the same 500 responses.

| 1 million cakes, 5 to 12 layers each | Speir, 256 MB limit | Elasticsearch 9.6, 1 GB heap |
| --- | --- | --- |
| Memory, highest seen | **158 MB** | 2.5 GB |
| Loading | 59 s | **52 s** |
| Disk | 497 MB | **430 MB** |
| A whole request, median (19 in 20 within) | 65 ms (237 ms) | **42 ms (179 ms)** |
| ... without layer counts | 20 ms (43 ms) | **17 ms (34 ms)** |

## What works

- **Queries:** match (operator, minimum_should_match, fuzziness), multi_match (all types, `field^boost`; `bool_prefix` without fuzziness), match_phrase, match_phrase_prefix, match_bool_prefix, query_string, simple_query_string, term, terms, range (with date math), exists, ids, prefix, wildcard, regexp, fuzzy, bool, constant_score, dis_max, boosting, function_score (field values, decays, random, weights, scripts such as `cosineSimilarity`), more_like_this, match_all, match_none, intervals (match, any_of, all_of, use_field), all the span queries, nested (also in each other; all score modes), script, script_score, terms_set, geo_distance, geo_bounding_box, geo_shape, geo_grid, distance_feature, rank_feature, knn, dense_vector, sparse_vector, pinned. `_name` works on every one.
- **Searches:** sort (also by `_geo_distance`, by a script, and by the fields of `nested` objects with a `filter`), from/size, search_after, scroll, point in time (`pit`), slice, `_source`, `fields`, `docvalue_fields`, `stored_fields`, `script_fields`, post_filter, min_score, highlight (the default highlighter), collapse, rescore, inner_hits (in `nested` and `collapse`, also with `highlight`), suggest (`term` for "did you mean", `completion` while typing), `?q=`, `filter_path`, routing. Hit counts are always exact.
- **Vectors:** `knn` beside a query, several at once, as a query or on `nested` objects, with a `filter` and `similarity`, and `lookup` for the vector of another record. `retriever` puts searches together: `standard`, `knn`, `rrf`, `linear`, `rescorer` and `pinned`, also inside each other.
- **Several indexes in one search**: a list (`a,b`), a pattern (`logs-*,-logs-old`) or all of them, also when a field has another type in each, and with `indices_boost`, scrolls and points in time. When one can't answer, the others do, and `_shards` says which failed and why.
- **Aliases**: names for one or more indexes, with a `filter`, `routing` or an index to write to. A list of changes is made in one go, so an alias can move to a rebuilt index without a pause. **Templates**, made of components, give new indexes their mapping, settings and aliases.
- **Scripts** in Painless, wherever Elasticsearch takes them in a search, and in `_update`, `_update_by_query`, `_reindex` and the filters of an analyzer: functions, lambdas, regular expressions, lists, maps, streams, texts, dates and `Math`. **Runtime fields**, in the mapping or in a request, are worked out while searching. **Search templates** (Mustache) fill in a search. Scripts and templates can be kept under `/_scripts`.
- **Aggregations**, nested as deep as you like:
  - Groups: terms, multi_terms, rare_terms, significant_terms, significant_text, composite (to page through all of them), range, date_range, histogram, date_histogram and auto_date_histogram (with time zones), filter, filters, adjacency_matrix, missing, global, nested, reverse_nested, sampler, diversified_sampler. By place or address: geo_distance, geohash_grid, geotile_grid, ip_range, ip_prefix.
  - Numbers: avg, min, max, sum, stats, extended_stats, value_count, cardinality, percentiles, percentile_ranks, boxplot, median_absolute_deviation, weighted_avg, string_stats, matrix_stats, rate, top_metrics, geo_bounds, geo_centroid, scripted_metric. And top_hits, for the records themselves.
  - Worked out from other groups: derivative, cumulative_sum, serial_diff, normalize, moving_fn, bucket_script, bucket_selector, bucket_sort, and avg, min, max, sum, stats, extended_stats and percentiles over buckets.
- **Fields:** text, keyword, wildcard, long, integer, short, byte, unsigned_long, double, float, half_float, scaled_float, boolean, date, date_nanos, ip, geo_point, geo_shape, match_only_text, token_count, ranges (integer_range, long_range, float_range, double_range, date_range, ip_range), dense_vector (decimals, bfloat16, bytes or bits), sparse_vector, rank_feature, rank_features, binary, completion, flattened, alias, object, nested, sub-fields (`name.raw`), and new fields added as they appear (or not, with `dynamic`, or your way, with `dynamic_templates`). `copy_to`, `null_value`, `normalizer`, `ignore_above` and `ignore_malformed` too. With `script`, a field gets its value from the others when a record is saved. `fielddata` counts and sorts by the words of a text.
- **Analyzers:** one for each of 35 languages, from `arabic` to `turkish`, with `cjk` for Chinese, Japanese and Korean. Also standard, simple, stop, whitespace, keyword, pattern, fingerprint, and your own, made of Elasticsearch's character filters (`html_strip`, `mapping`, `pattern_replace`), 12 tokenizers (`ngram`, `edge_ngram`, `pattern`, `path_hierarchy` and so on) and most token filters: stemmers, stop words, `asciifolding`, `shingle`, `word_delimiter_graph`, `multiplexer`. One named `default` is for every text field that doesn't name another, and `default_search` for searching those.
- **Synonyms**, also of several words ("ny, new york"), with `synonym` and `synonym_graph`. The rules are in the settings of an index, or in a set of their own (`/_synonyms`) that you can change at any time without saving the records again.
- **Limits:** Elasticsearch's own on how much a request or a record can ask for, such as `max_result_window`, `max_terms_count` and `mapping.total_fields.limit`, with its defaults. An index can set others.
- **Requests:** index create/get/delete/exists/open/close, `_aliases`, `_alias`, `_index_template`, `_component_template`, `_template`, `_mapping`, `_settings`, `_doc`, `_create`, `_update`, `_bulk`, `_mget`, `_search`, `_msearch`, `_search/template`, `_msearch/template`, `_render/template`, `_scripts`, `_scripts/painless/_execute`, `_count`, `_explain`, `_validate/query`, `_field_caps`, `_stats`, `_update_by_query`, `_delete_by_query`, `_reindex`, `_tasks`, `_search/scroll`, `_pit`, `_analyze`, `_synonyms`, `_reload_search_analyzers`, `_refresh`, `_forcemerge`, `_cluster/health`, `_cluster/settings`, `_cat/indices`, `_cat/aliases`, `_cat/count`, `_cat/health`, `_cat/templates`, `_security/api_key`, `_security/_authenticate`, `_ingest/pipeline`, `_ingest/processor/grok`.

**Anything else is an error that names what isn't supported.** It never ignores part of a request. The main things missing: users and roles, storage for logs and metrics, and more than one server. [ROADMAP.md](ROADMAP.md) has the whole list.

## Where it differs from Elasticsearch

- With several indexes, `terms` still counts exactly. Elasticsearch counts the best of each index and can miss some, unless `shard_size` is high enough.
- `cardinality`, `percentiles`, `percentile_ranks`, `boxplot` and `median_absolute_deviation` are exact. Elasticsearch estimates them once there are a few thousand values, so its answers can be a little off. Asking for its other way to estimate (`hdr`) is an error.
- Aggregations: `moving_percentiles`, `cumulative_cardinality`, `variable_width_histogram`, `categorize_text`, `time_series` and `t_test` are errors, and so are several paths in one `buckets_path`.
- Some answers of Elasticsearch can't be right, and Speir gives the right ones: aggregations inside `rare_terms`, or inside an `adjacency_matrix` that is itself in groups, miss records or count others. `significant_terms` also counts records that were deleted, until the files are merged.
- Groups that are equally `significant`, and records of several indexes with the same sort value in `top_hits`, can come in another order.
- `_shards.skipped` counts the indexes that can't have a match only when the search is sorted by a field. In Elasticsearch it also depends on how fast each one answers. For an API key with a `query` it's always 0, as it would say something about the dates of hidden records.
- Several indexes: a scroll sorted by `_doc` goes through one after the other. Collapsing on a field that has another type in another index, and `format` on a field that the first index doesn't have, are errors.
- Templates: `{index}` in the name of an alias, and data streams are errors. So are index names with a date in them (`<logs-{now/d}>`).
- With `collapse` and `rescore` together over several indexes, and with `min_score` and `filter` aggregations, Elasticsearch gives answers that can't be right: groups that are mixed up, and counts that include what `min_score` leaves out. Speir gives the right ones.
- A word beside a fuzzy word that also finds it (`fox box~` in `query_string`) gets a slightly higher score.
- A phrase with `slop` can't have the same word twice (an error).
- Inside `nested`, the span queries, `intervals`, `more_like_this` and `terms_set` are errors.
- `nested` fields: they can't have a `flattened` field, a `text` with `fielddata` or a field with a `script`, and sorting by one can't have `mode: median`. Their `inner_hits` can't have `collapse`, nor `fields` when one nested field is inside another; `docvalue_fields` works (all errors).
- What a mapping leaves out of `_source` isn't shown and can't be got back with a request, but it's still in the files on disk.
- `intervals` can't have the same rule twice unless `ordered`, `max_gaps` around groups, or words the analyzer drops before others (all errors).
- Highlighting: only the default highlighter, with the English sentence rules. The others, and `matched_fields`, are errors.
- "Did you mean": there's `term`, not `phrase`. `completion` has no contexts. When a record has several inputs that match, Elasticsearch sometimes leaves out other records that should be in the list. Speir gives them.
- Places: `indexed_shape`, the `geohex_grid` and `geo_line` aggregations (paid in Elasticsearch), vector tiles, and counting `geo_shape` fields other than with `geo_bounds` are errors. So are shapes over a pole, or wider than the world.
- Elasticsearch misses a shape when a `geo_shape` circle only touches the middle of a side shorter than 1 degree. And `ip_prefix` with the length of an IPv4 address counts a record with several IPv6 ones more than once. Speir gives the right answer.
- Ranges: a field with a range can't have `fields` or `copy_to`, and a range without an end can only be in a `histogram` with `hard_bounds` (errors).
- Vectors: `knn` finds the closest records, not most of them, so it can find others than Elasticsearch, and scores differ where Elasticsearch estimates them (every kind of index but `hnsw` and `flat`). `num_candidates`, `index_options` and `rescore_vector` are checked and shown, but don't change what's found. In a `knn` on nested objects, a filter with an `exists` for a field of the record works; Elasticsearch then finds nothing.
- `rrf` and `linear` are only in Elasticsearch's paid versions. They were written from its documentation and [checked against that](tests/ranks.py), not against its answers.
- Vectors: there are no models, so `text_embedding`, `semantic_text` and `text_similarity_reranker` are errors. So are `rank_vectors`, `bbq_disk`, the retrievers `rule` and `diversify`, and `explain` with a retriever that makes a list. A `sparse_vector` shows its weights as they were sent; Elasticsearch rounds them.
- `_forcemerge` answers when it's done (`wait_for_completion=false` is an error), and deleted records are gone then. Elasticsearch keeps them for a while.
- In a `regexp`, the rare operators `~ & # <>` are errors, unless they're escaped or turned off with `flags`.
- `_explain` and `explain` give the score of each part of a query, in other words than Elasticsearch's and without the statistics behind it. `_validate/query` words its explanation differently too.
- `_update_by_query`, `_delete_by_query` and `_reindex` also see what was saved just before, without a `_refresh`. They can't read from another server. How a task that ran in the background went is forgotten when Speir stops.
- Scripts: a class or a method that Speir doesn't have is an error that names it. So are `_termStats`, `explanation`, going through all of `params`, scripts about `geo_shape` and range fields, and the languages `expression` and Java. Runtime fields can't be of type `lookup`.
- A script that returns the values of a field as they are inside a list or map (`return ['a': doc['tags']]`) gives each record its own. Elasticsearch gives them all those of the last record.
- A script stops with an error after 30 seconds, at 64 MB (256 MB for what `scripted_metric` keeps), and when lists are more than 500 deep in each other. In Elasticsearch, one that needs too much can take the server down with it. When the `timeout` of a search ends during a script, that's an error too, not a part of the answer.
- A script can't save a record with more than 127 lists and objects inside each other.
- The slices of a scroll or a `pit` hold other records than Elasticsearch's, but together also all of them, once. `field` in a slice is an error.
- An index whose synonyms must be right (`lenient: false`) isn't made when they aren't, and a change to a set that such an index can't use is refused. Elasticsearch accepts both, and then that index stops working.
- `highlight` on a phrase with synonyms of several words is an error. So are `intervals` when a word has synonyms both of one word and of several.
- These parts of analyzers are errors: the tokenizers `classic`, `uax_url_email` and `thai`; the filters `kstem`, `classic`, `word_delimiter` (there is `word_delimiter_graph`), `hunspell`, `min_hash`, `delimited_payload` and the decompounders; everything from a file (`stopwords_path` and so on) or a plugin (`icu`, `phonetic`, `kuromoji`); `search_quote_analyzer`; and `explain` in `_analyze`.
- Rare characters: a `\b` in a pattern next to a combining accent, a pattern that cuts an emoji in half, and a `max_token_length` of only a few letters can give other words than Elasticsearch.
- There's one shard, so `routing` is only checked and shown. `_stats` has the counts and sizes, not the timings.
- When a search has parts that make no difference, such as a `match_all` in `must_not`, Elasticsearch forgets their `_name`. Speir still shows it.
- Scores can differ in the last of their seven digits, and so can the order of records that are that close.
- Thai, Lao, Khmer and Burmese text is split into letters instead of phrases, and some rare symbols are skipped.
- The `filter` of an alias is for searches. As in Elasticsearch, reading a record by its id ignores it, so use the `query` of an API key to keep records from someone.
- An API key with a `query` can't write at all. In Elasticsearch it can still overwrite records it doesn't see.
- `refresh_interval` and shard settings are accepted and do nothing. New records can be found within a second, or at once with `?refresh=true`.

## How it works

- A write is confirmed once it's in a log on disk (fsync). Commits to the index happen every second, and a restart replays whatever the last commit didn't have.
- Tantivy's fields are fixed when an index is made. So each index has spare numbered fields that new ones are assigned to, and it is rebuilt with twice as many when they run out (0.2 s for a small index, 25 s for a million records; searches carry on, writes wait).
- Records with the same score or sort value come back in the order they were written, so paging doesn't shuffle them.
- Objects in a `nested` field aren't records of their own, as they are in Elasticsearch. Each value also stores which object it came from. A search finds records with all the values, then checks that one object has them together.
- Synonyms and n-grams put several words in one place. The score needs to know how long a text is without them, so such a field has a second, hidden one that only holds its length.
- Vectors are kept twice, with all their digits and with one byte for each number. The bytes give a highest possible score, so only the few that could still be among the best are compared in full. The JSON of a record is kept without its vectors, and they're put back when a request asks for them.
- The records a count works on are one bit each, 125 KB per million, and `filters` buckets are spread over the free processor cores.
- Index files are read through the system's file cache with its own read-ahead off, because it guesses. With it on, searches under a tight memory limit took 80 ms instead of 1. Speir knows which part of a file a search needs, such as the list of a word's records, and asks for all of it at once. On a server whose disk takes 1 ms for each read, the first search in 3 million records after a start took 1.3 seconds instead of 11, and later ones for new words took a little over half as long as before.

## Tests

```bash
cargo test && cargo build --release
tests/compat.py        # 2,050 requests, compared with the recorded answers of Elasticsearch 9.6
tests/objects.py       # searches in nested objects, compared with an index that has each object as a record
tests/filled.py        # fields that a script fills in, compared with the same values sent
tests/fuzz.py localhost:9200 localhost:9201    # random searches, compared with a running Elasticsearch
tests/fuzzers/nested.py 1 400    # the same for one feature at a time: analyzers, synonyms, highlight, places, vectors and so on
tests/upgrade.py       # opens data written by earlier versions, and compares it with a new index (Python 3.12 or newer)
uv run --no-project --with pyyaml tests/parity.py    # Elasticsearch's own REST tests: how far off a drop-in replacement is
tests/ranks.py         # rrf and linear, compared with the example in Elasticsearch's guide and with lists put together by hand
tests/access.py        # everything a limited API key can ask, compared with a server that never had the hidden records
tests/process.py       # processors of your own, also slow, broken and missing ones
tests/backup.py        # backups made during writes and merges: each is restored and compared with what was confirmed
tests/sets.py          # synonym sets that change during restarts, searches and writes
tests/crash.py         # kills it mid-write again and again, and checks nothing confirmed was lost
uv run --no-project --with 'elasticsearch==9.*' tests/clients.py    # the official Python client
(cd node && npm install && npm test)    # the Node.js library
(cd examples/files && npm install && npm test)    # reading files of every kind, also damaged and hostile ones
```

`compat.py` compares the records, their order, scores to 4 digits, counts and aggregations, and for the newer features the whole answer. 2,030 give the same answer, the ten examples among them; the other 20 are unsupported or ask for too much, and must give an error. `fuzz.py` and `fuzzers/` found what hand-written cases missed. The last 9,000 random searches of `fuzz.py` had no wrong answers (13% got an error saying what isn't supported), and what the fuzzers still find is in [the list above](#where-it-differs-from-elasticsearch). To add a case to `compat.py`, add a line and record again with a real Elasticsearch: `tests/compat.py --record localhost:9200`.

`bench/bench.py` compares it with the others, `bench/growth.py` and `bench/report.py` make [BENCHMARKS.md](BENCHMARKS.md), and `bench/stress.py` and `bench/chart.py` the stress test and its chart (`bench/results/stress.html`, with every number). `bench/seasearch/` has the image and the comparison that ruled out SeaSearch: 60 of 111 requests gave Elasticsearch's answer, and `_update` replaced whole records without an error.

## Built with AI

Claude Code wrote Speir, and I steer it. How I think about that:

> AI is the future, and it lets us build faster than ever. What takes days today will take a model minutes in six months.
>
> So I don't stress over code smell or style. This may not be the best code, but in a few months AI will probably be the one fixing it anyway. My job is to steer: pick what's worth building, and make sure it works. Don't sweat the small things. Build value.

For a search server, working means giving the right answers, and that's what the [tests](#tests) are for.

## Contributing

[CONTRIBUTING.md](CONTRIBUTING.md) says how to report a wrong answer or send a change, also one made with AI. [AGENTS.md](AGENTS.md) has the instructions for AI agents, and [SECURITY.md](SECURITY.md) how to report a security problem.

## License

[MIT](LICENSE): use it, change it and sell it as you like. Tantivy, which it's built on, is MIT too. The stemmers and word lists come from [Snowball and Apache Lucene](NOTICE).

Speir has nothing to do with Elastic. Elasticsearch is a trademark of Elasticsearch B.V.
