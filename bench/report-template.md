# Benchmarks

Speir on its own, measured after every 250,000 records up to 5 million, with records of three sizes and of three kinds. It searches with **256 MB** of memory and adds with 512 MB.

Times are what **19 of 20 requests finish within**, in milliseconds. The middle request is usually much faster; those numbers are in [`growth.json`](bench/results/growth.json).

{{findings}}

## At 5 million records

{{glance}}

{{stopped}}

*Memory* is what `docker stats` shows after the searches. *Peak while adding* is the most it showed in any step. Some of that is file cache, which is given back when something else needs it.

{{speed}}

*Slow from* is the first of three steps in a row over 100 ms. The last line is a search during a bulk load. Loads were short, so it comes from few searches and jumps around.

## By size

The same product records with less or more text.

{{size}}

## By kind

Three kinds of records of about the same size.

{{kind}}

Both groups use the same axes.

## Every step

{{every}}

## How it was measured

- **Machine**: {{machine}}, a MacBook Air. A server with a slower disk or processor gives other numbers. Compare the steps and the kinds with each other rather than with numbers from somewhere else.
- **Records** are generated: the words follow the uneven spread of real language, but it isn't real text. Titles, prices and dates are random.
- **Each step** adds 250,000 records over two connections with 512 MB, searching meanwhile, then waits until merging in the background is done. The limit is then lowered to 256 MB, and each request is sent 70 times, one after another, with other words and filters each time. The first 10 aren't counted. It waits until other programs use less than one processor core, and measures again if they got busy meanwhile.
- **Not measured**: many people searching at the same moment, and records being changed for months.

| Request | What it asks |
| --- | --- |
| get one by id | one record |
| one word | the 10 best matches in title and description, and how many there are |
| two words with typos | both words, each with a letter missing |
| filters + sort | category, price range and stock, newest first |
| word + filters + sort | the same with a word, cheapest first |
| word + counts | one word, and how many matches there are per category |
| counts over everything | records per category over nearly all of them |
| monthly report over everything | records and average price per month over nearly all of them |
| save one record | replaces a record |

Run it yourself (10 to 25 minutes for each kind, and 25 GB of free disk for the large ones, 8 GB for the others):

```bash
docker build -t speir:bench .
cd bench
uv run --no-project --with numpy growth.py products-small products products-large articles orders
python3 report.py
```

[Where Speir gets too slow](README.md#how-far-it-goes) goes past 5 million, and [the README](README.md) compares it with Elasticsearch.
