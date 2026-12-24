# Benchmarks

Speir on its own, measured after every 250,000 records up to 5 million, with records of three sizes and of three kinds. It searches with **256 MB** of memory and adds with 512 MB.

Times are what **19 of 20 requests finish within**, in milliseconds. The middle request is usually much faster; those numbers are in [`growth.json`](bench/results/growth.json).

- **4 of the 5 kinds of records reached 5 million with 256 MB, and the other one stopped for lack of disk, not memory.** Memory hardly grew on the way: 48 to 129 MB, whatever the size.
- **Ordinary requests stay under 80 ms.** The slowest are words with typos. At 5 million, a word with filters and sorting takes 7.2 to 26 ms.
- **More text makes searching for words slower, but not filters or reports.** Reports only depend on how many records they go over: about 36 ms for each million. Tie them to a search or a filter when there are more than a million.
- **Disk is about the size of the records as JSON**: 1.3 to 2.6 GB for 5 million.
- **Searches are slower during a bulk load**: up to 153 ms. Adding also uses more memory, up to 282 MB.

## At 5 million records

|  | A record | Is | Disk | Memory | Peak while adding | Records added a second |
| --- | ---: | --- | ---: | ---: | ---: | ---: |
| **Small products** | 270 B | a title, a line of text, brand, category, tags, price, rating, stock and date | 1.3 GB | 73 MB | 215 MB | 80,800 |
| **Products** | 510 B | the same with a paragraph of text | 2.6 GB | 65 MB | 239 MB | 52,600 |
| **Large products, 2.75M records** | 2,060 B | the same with a page of text | 5.7 GB | 70 MB | 282 MB | 14,000 |
| **Articles** | 510 B | mostly text: a headline and a paragraph, a category, a date | 2.6 GB | 55 MB | 221 MB | 53,400 |
| **Orders** | 520 B | mostly fields: 10 keywords, 6 numbers, 3 dates, little text | 2.2 GB | 54 MB | 252 MB | 49,900 |

**Large products stopped at 2.75 million, because the test computer's disk was nearly full.** An earlier version reached 5 million of them, with every ordinary request under 80 ms.

*Memory* is what `docker stats` shows after the searches. *Peak while adding* is the most it showed in any step. Some of that is file cache, which is given back when something else needs it.

| ms | Small products | Products | Large products, 2.75M records | Articles | Orders |
| --- | ---: | ---: | ---: | ---: | ---: |
| get one by id | 1.1 | 0.9 | 1.6 | 1.0 | 0.9 |
| one word | 6.7 | 13 | 11 | 8.5 | 5.9 |
| two words with typos | 39 | 80 | 58 | 39 | 35 |
| filters + sort | 43 | 44 | 24 | 43 | 43 |
| word + filters + sort | 8.5 | 23 | 26 | 26 | 7.2 |
| word + counts | 2.9 | 8.1 | 17 | 8.8 | 2.6 |
| counts over everything | 69 | 74 | 41 | 67 | 70 |
| monthly report over everything | 177 (slow from 3M) | 184 (slow from 3M) | 99 | 178 (slow from 3M) | 177 (slow from 3M) |
| save one record | 1.1 | 1.3 | 1.3 | 1.2 | 1.3 |
| word + filters + sort, while adding | 11 | 27 | 101 | 32 | 22 |

*Slow from* is the first of three steps in a row over 100 ms. The last line is a search during a bulk load. Loads were short, so it comes from few searches and jumps around.

## By size

The same product records with less or more text.

<img src="bench/results/growth-size-search.svg" width="400" alt="Word + filters + sort, 19 of 20 searches finish within, in ms: small products 8.5 ms at 5M, products 23 ms at 5M, large products 26 ms at 2.75M">
<img src="bench/results/growth-size-report.svg" width="400" alt="Monthly report over every record, 19 of 20 finish within, in ms: small products 177 ms at 5M, products 184 ms at 5M, large products 99 ms at 2.75M">
<img src="bench/results/growth-size-memory.svg" width="400" alt="Memory while searching, in MB, with a limit of 256 MB: small products 73 MB at 5M, products 65 MB at 5M, large products 70 MB at 2.75M">
<img src="bench/results/growth-size-disk.svg" width="400" alt="Disk, in GB: small products 1.3 GB at 5M, products 2.6 GB at 5M, large products 5.7 GB at 2.75M">

## By kind

Three kinds of records of about the same size.

<img src="bench/results/growth-kind-search.svg" width="400" alt="Word + filters + sort, 19 of 20 searches finish within, in ms: products 23 ms at 5M, articles 26 ms at 5M, orders 7.2 ms at 5M">
<img src="bench/results/growth-kind-report.svg" width="400" alt="Monthly report over every record, 19 of 20 finish within, in ms: products 184 ms at 5M, articles 178 ms at 5M, orders 177 ms at 5M">
<img src="bench/results/growth-kind-memory.svg" width="400" alt="Memory while searching, in MB, with a limit of 256 MB: products 65 MB at 5M, articles 55 MB at 5M, orders 54 MB at 5M">
<img src="bench/results/growth-kind-disk.svg" width="400" alt="Disk, in GB: products 2.6 GB at 5M, articles 2.6 GB at 5M, orders 2.2 GB at 5M">

Both groups use the same axes.

## Every step

<details><summary><b>Small products</b>, 270 B a record</summary>

| Records | get one by id | one word | two words with typos | filters + sort | word + filters + sort | word + counts | counts over everything | monthly report over everything | save one record | word + filters + sort, while adding | adding 250,000 | memory, MB | peak while adding, MB | disk, MB |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 250,000 | 0.4 | 0.7 | 16 | 3.1 | 1.3 | 1.1 | 4.8 | 10 | 1.1 | 20 | 3 s | 73 | 197 | 71 |
| 500,000 | 0.4 | 0.8 | 19 | 5.3 | 1.5 | 1.3 | 8.2 | 18 | 1.1 | 24 | 3 s | 74 | 181 | 137 |
| 750,000 | 0.5 | 1.1 | 19 | 7.3 | 1.9 | 1.4 | 12 | 27 | 1.1 | 5.8 | 3 s | 70 | 179 | 202 |
| 1,000,000 | 0.6 | 0.9 | 21 | 9.1 | 2.2 | 1.3 | 18 | 34 | 1.0 | 19 | 3 s | 68 | 175 | 268 |
| 1,250,000 | 0.7 | 2.1 | 34 | 12 | 2.9 | 1.5 | 18 | 42 | 1.4 | 20 | 3 s | 88 | 205 | 340 |
| 1,500,000 | 0.7 | 3.9 | 23 | 14 | 3.2 | 1.4 | 22 | 51 | 1.1 | 6.5 | 3 s | 68 | 187 | 399 |
| 1,750,000 | 0.5 | 1.4 | 34 | 15 | 3.5 | 1.7 | 23 | 59 | 1.1 | 10 | 3 s | 87 | 166 | 470 |
| 2,000,000 | 0.7 | 3.5 | 23 | 18 | 4.0 | 1.7 | 27 | 67 | 1.1 | 25 | 3 s | 87 | 189 | 530 |
| 2,250,000 | 0.7 | 1.6 | 35 | 20 | 4.3 | 1.8 | 30 | 76 | 1.1 | 18 | 3 s | 102 | 210 | 601 |
| 2,500,000 | 0.7 | 4.5 | 39 | 22 | 5.0 | 1.9 | 33 | 85 | 1.2 | 17 | 3 s | 110 | 192 | 668 |
| 2,750,000 | 0.8 | 6.1 | 38 | 24 | 5.4 | 1.9 | 36 | 95 | 1.2 | 26 | 3 s | 57 | 215 | 732 |
| 3,000,000 | 0.5 | 2.0 | 39 | 26 | 5.3 | 2.2 | 41 | 103 | 1.0 | 27 | 3 s | 66 | 170 | 798 |
| 3,250,000 | 0.7 | 5.8 | 53 | 28 | 6.1 | 2.3 | 43 | 113 | 1.1 | 17 | 3 s | 67 | 187 | 870 |
| 3,500,000 | 0.8 | 6.4 | 42 | 31 | 6.4 | 2.4 | 47 | 123 | 1.1 | 18 | 3 s | 72 | 193 | 929 |
| 3,750,000 | 0.6 | 2.2 | 52 | 32 | 6.7 | 2.4 | 49 | 132 | 1.0 | 25 | 3 s | 51 | 172 | 1,001 |
| 4,000,000 | 0.7 | 5.0 | 26 | 35 | 7.0 | 2.4 | 59 | 143 | 1.1 | 19 | 3 s | 70 | 157 | 1,046 |
| 4,250,000 | 0.7 | 2.1 | 38 | 36 | 7.6 | 2.7 | 62 | 155 | 1.2 | 20 | 3 s | 67 | 169 | 1,117 |
| 4,500,000 | 0.8 | 5.2 | 42 | 38 | 8.0 | 2.8 | 61 | 159 | 1.0 | 26 | 3 s | 63 | 179 | 1,184 |
| 4,750,000 | 1.4 | 6.4 | 40 | 40 | 8.1 | 2.7 | 64 | 170 | 1.2 | 23 | 3 s | 63 | 198 | 1,248 |
| 5,000,000 | 1.1 | 6.7 | 39 | 43 | 8.5 | 2.9 | 69 | 177 | 1.1 | 11 | 3 s | 73 | 170 | 1,315 |

</details>

<details><summary><b>Products</b>, 510 B a record</summary>

| Records | get one by id | one word | two words with typos | filters + sort | word + filters + sort | word + counts | counts over everything | monthly report over everything | save one record | word + filters + sort, while adding | adding 250,000 | memory, MB | peak while adding, MB | disk, MB |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 250,000 | 0.4 | 1.0 | 26 | 3.0 | 1.9 | 1.3 | 4.5 | 10 | 1.1 | 4.6 | 4 s | 81 | 222 | 145 |
| 500,000 | 0.9 | 3.6 | 24 | 5.2 | 3.4 | 1.6 | 8.4 | 19 | 1.3 | 17 | 5 s | 48 | 222 | 273 |
| 750,000 | 0.9 | 3.1 | 22 | 7.4 | 4.4 | 2.1 | 12 | 26 | 1.0 | 7.5 | 5 s | 58 | 184 | 401 |
| 1,000,000 | 0.7 | 4.4 | 21 | 9.3 | 5.3 | 2.3 | 15 | 33 | 1.1 | 25 | 4 s | 55 | 171 | 530 |
| 1,250,000 | 1.0 | 5.9 | 46 | 12 | 6.9 | 2.9 | 18 | 42 | 1.2 | 8.0 | 5 s | 54 | 197 | 675 |
| 1,500,000 | 0.9 | 6.1 | 48 | 14 | 7.7 | 3.1 | 21 | 50 | 1.1 | 29 | 6 s | 49 | 200 | 805 |
| 1,750,000 | 0.8 | 7.5 | 44 | 16 | 9.0 | 3.5 | 24 | 59 | 1.1 | 22 | 5 s | 61 | 169 | 933 |
| 2,000,000 | 0.9 | 8.6 | 56 | 18 | 9.9 | 4.0 | 27 | 67 | 1.2 | 22 | 4 s | 70 | 183 | 1,073 |
| 2,250,000 | 0.8 | 5.7 | 67 | 21 | 11 | 4.3 | 34 | 80 | 1.2 | 71 | 5 s | 66 | 198 | 1,206 |
| 2,500,000 | 0.8 | 6.3 | 68 | 23 | 12 | 4.6 | 38 | 90 | 1.2 | 68 | 5 s | 72 | 197 | 1,336 |
| 2,750,000 | 0.7 | 7.0 | 29 | 24 | 14 | 4.8 | 41 | 97 | 1.2 | 40 | 5 s | 118 | 195 | 1,410 |
| 3,000,000 | 0.9 | 7.0 | 41 | 26 | 14 | 5.1 | 45 | 106 | 1.2 | 34 | 5 s | 75 | 239 | 1,551 |
| 3,250,000 | 0.9 | 5.0 | 40 | 42 | 15 | 5.8 | 50 | 118 | 1.2 | 36 | 5 s | 96 | 221 | 1,679 |
| 3,500,000 | 0.9 | 10 | 50 | 30 | 16 | 6.0 | 52 | 126 | 1.1 | 29 | 5 s | 78 | 211 | 1,813 |
| 3,750,000 | 1.0 | 10 | 48 | 33 | 18 | 6.3 | 60 | 139 | 1.2 | 25 | 4 s | 66 | 219 | 1,942 |
| 4,000,000 | 0.8 | 9.1 | 62 | 35 | 19 | 7.1 | 57 | 146 | 1.2 | 25 | 5 s | 74 | 180 | 2,082 |
| 4,250,000 | 0.9 | 7.5 | 61 | 37 | 20 | 7.4 | 63 | 155 | 1.3 | 83 | 5 s | 71 | 185 | 2,210 |
| 4,500,000 | 1.0 | 12 | 70 | 39 | 21 | 7.4 | 70 | 165 | 1.2 | 47 | 5 s | 79 | 182 | 2,344 |
| 4,750,000 | 1.1 | 12 | 66 | 41 | 22 | 7.8 | 70 | 175 | 1.1 | 40 | 4 s | 66 | 176 | 2,472 |
| 5,000,000 | 0.9 | 13 | 80 | 44 | 23 | 8.1 | 74 | 184 | 1.3 | 27 | 5 s | 65 | 200 | 2,612 |

</details>

<details><summary><b>Large products</b>, 2,060 B a record</summary>

| Records | get one by id | one word | two words with typos | filters + sort | word + filters + sort | word + counts | counts over everything | monthly report over everything | save one record | word + filters + sort, while adding | adding 250,000 | memory, MB | peak while adding, MB | disk, MB |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 250,000 | 0.7 | 3.8 | 26 | 3.5 | 4.2 | 2.6 | 4.8 | 11 | 1.1 | 17 | 15 s | 74 | 237 | 545 |
| 500,000 | 0.8 | 4.2 | 14 | 5.8 | 6.2 | 4.0 | 8.7 | 19 | 1.6 | 30 | 17 s | 62 | 228 | 1,039 |
| 750,000 | 0.8 | 6.1 | 36 | 7.9 | 8.6 | 5.2 | 12 | 26 | 1.2 | 39 | 15 s | 89 | 239 | 1,584 |
| 1,000,000 | 1.4 | 7.3 | 37 | 11 | 11 | 7.5 | 16 | 35 | 1.4 | 70 | 22 s | 61 | 237 | 2,088 |
| 1,250,000 | 1.7 | 11 | 27 | 12 | 14 | 7.9 | 20 | 42 | 1.4 | 52 | 16 s | 55 | 203 | 2,585 |
| 1,500,000 | 1.2 | 6.7 | 45 | 14 | 15 | 9.4 | 20 | 54 | 1.3 | 47 | 16 s | 60 | 193 | 3,129 |
| 1,750,000 | 1.1 | 10 | 39 | 17 | 17 | 11 | 25 | 61 | 1.7 | 130 | 22 s | 60 | 216 | 3,629 |
| 2,000,000 | 1.6 | 15 | 45 | 19 | 20 | 12 | 30 | 71 | 1.5 | 93 | 18 s | 83 | 228 | 4,135 |
| 2,250,000 | 1.3 | 10 | 57 | 21 | 22 | 13 | 34 | 81 | 1.5 | 65 | 17 s | 129 | 255 | 4,675 |
| 2,500,000 | 1.3 | 14 | 58 | 23 | 25 | 15 | 37 | 88 | 1.3 | 136 | 22 s | 74 | 282 | 5,176 |
| 2,750,000 | 1.6 | 11 | 58 | 24 | 26 | 17 | 41 | 99 | 1.3 | 101 | 17 s | 70 | 230 | 5,678 |

It stopped there because the test computer's disk was nearly full.

</details>

<details><summary><b>Articles</b>, 510 B a record</summary>

| Records | get one by id | one word | two words with typos | filters + sort | word + filters + sort | word + counts | counts over everything | monthly report over everything | save one record | word + filters + sort, while adding | adding 250,000 | memory, MB | peak while adding, MB | disk, MB |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 250,000 | 0.4 | 0.9 | 27 | 3.0 | 2.1 | 1.4 | 4.6 | 10 | 1.1 | 7.5 | 5 s | 75 | 209 | 149 |
| 500,000 | 0.7 | 3.8 | 25 | 5.4 | 3.4 | 1.9 | 8.8 | 19 | 1.1 | 16 | 5 s | 50 | 193 | 278 |
| 750,000 | 0.9 | 3.1 | 23 | 7.2 | 4.8 | 2.2 | 13 | 27 | 1.3 | 19 | 5 s | 53 | 170 | 408 |
| 1,000,000 | 0.8 | 4.8 | 22 | 9.3 | 6.0 | 2.5 | 16 | 35 | 1.2 | 27 | 5 s | 59 | 194 | 539 |
| 1,250,000 | 0.9 | 5.7 | 37 | 12 | 7.8 | 3.0 | 20 | 43 | 1.1 | 21 | 5 s | 70 | 184 | 682 |
| 1,500,000 | 0.8 | 4.8 | 48 | 14 | 8.0 | 3.5 | 23 | 52 | 1.1 | 30 | 5 s | 87 | 209 | 818 |
| 1,750,000 | 0.8 | 9.3 | 50 | 16 | 9.5 | 3.8 | 27 | 64 | 1.1 | 20 | 5 s | 79 | 220 | 950 |
| 2,000,000 | 0.7 | 10 | 47 | 19 | 11 | 4.2 | 31 | 70 | 1.1 | 21 | 4 s | 64 | 203 | 1,080 |
| 2,250,000 | 1.1 | 8.3 | 58 | 20 | 12 | 4.7 | 30 | 75 | 1.1 | 19 | 5 s | 62 | 191 | 1,223 |
| 2,500,000 | 1.3 | 9.5 | 41 | 22 | 14 | 5.4 | 35 | 84 | 1.3 | 78 | 5 s | 83 | 191 | 1,336 |
| 2,750,000 | 0.7 | 7.4 | 31 | 24 | 15 | 5.4 | 43 | 97 | 1.2 | 16 | 5 s | 100 | 207 | 1,430 |
| 3,000,000 | 0.8 | 8.4 | 32 | 27 | 16 | 5.8 | 44 | 102 | 1.2 | 19 | 5 s | 71 | 221 | 1,561 |
| 3,250,000 | 0.9 | 5.9 | 47 | 29 | 17 | 6.1 | 46 | 112 | 1.2 | 33 | 5 s | 64 | 178 | 1,705 |
| 3,500,000 | 0.9 | 7.5 | 44 | 30 | 18 | 6.5 | 45 | 121 | 1.1 | 153 | 5 s | 67 | 188 | 1,835 |
| 3,750,000 | 0.8 | 8.9 | 42 | 32 | 20 | 7.0 | 54 | 134 | 1.2 | 32 | 4 s | 62 | 190 | 1,965 |
| 4,000,000 | 0.8 | 8.0 | 39 | 34 | 21 | 7.2 | 57 | 142 | 1.3 | 25 | 5 s | 79 | 174 | 2,094 |
| 4,250,000 | 1.1 | 9.5 | 63 | 37 | 22 | 8.1 | 59 | 151 | 1.2 | 32 | 4 s | 63 | 177 | 2,243 |
| 4,500,000 | 1.1 | 6.8 | 62 | 38 | 23 | 8.2 | 63 | 162 | 1.3 | 86 | 5 s | 78 | 201 | 2,374 |
| 4,750,000 | 1.0 | 8.7 | 59 | 42 | 25 | 8.6 | 66 | 168 | 1.1 | 78 | 5 s | 72 | 180 | 2,503 |
| 5,000,000 | 1.0 | 8.5 | 39 | 43 | 26 | 8.8 | 67 | 178 | 1.2 | 32 | 4 s | 55 | 179 | 2,615 |

</details>

<details><summary><b>Orders</b>, 520 B a record</summary>

| Records | get one by id | one word | two words with typos | filters + sort | word + filters + sort | word + counts | counts over everything | monthly report over everything | save one record | word + filters + sort, while adding | adding 250,000 | memory, MB | peak while adding, MB | disk, MB |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 250,000 | 0.4 | 1.6 | 24 | 3.1 | 1.2 | 1.3 | 4.6 | 11 | 1.0 | 6.2 | 5 s | 71 | 206 | 118 |
| 500,000 | 0.6 | 0.9 | 25 | 5.3 | 1.5 | 1.3 | 9.1 | 19 | 1.2 | 21 | 5 s | 81 | 215 | 226 |
| 750,000 | 0.8 | 3.2 | 24 | 8.1 | 2.3 | 1.3 | 12 | 27 | 1.2 | 25 | 5 s | 67 | 202 | 334 |
| 1,000,000 | 0.9 | 2.8 | 24 | 9.3 | 2.5 | 1.4 | 15 | 34 | 1.3 | 18 | 5 s | 113 | 197 | 441 |
| 1,250,000 | 1.1 | 4.5 | 38 | 12 | 3.3 | 1.6 | 18 | 45 | 1.1 | 19 | 5 s | 72 | 235 | 557 |
| 1,500,000 | 0.8 | 5.2 | 38 | 14 | 3.1 | 1.7 | 21 | 51 | 1.1 | 21 | 5 s | 89 | 206 | 664 |
| 1,750,000 | 1.0 | 5.5 | 37 | 16 | 3.6 | 1.9 | 26 | 58 | 1.1 | 21 | 5 s | 108 | 202 | 772 |
| 2,000,000 | 0.8 | 6.5 | 38 | 18 | 3.6 | 1.8 | 29 | 68 | 1.5 | 26 | 5 s | 60 | 252 | 879 |
| 2,250,000 | 0.8 | 6.6 | 34 | 21 | 3.4 | 1.4 | 34 | 77 | 1.2 | 19 | 5 s | 66 | 186 | 987 |
| 2,500,000 | 0.7 | 2.5 | 33 | 22 | 4.2 | 1.9 | 35 | 85 | 1.3 | 32 | 6 s | 63 | 225 | 1,095 |
| 2,750,000 | 0.8 | 5.1 | 27 | 24 | 4.3 | 2.0 | 42 | 95 | 1.2 | 29 | 5 s | 72 | 213 | 1,187 |
| 3,000,000 | 0.8 | 3.7 | 27 | 26 | 5.0 | 2.1 | 42 | 106 | 1.3 | 17 | 5 s | 71 | 182 | 1,296 |
| 3,250,000 | 1.2 | 3.8 | 38 | 29 | 5.1 | 2.1 | 48 | 117 | 1.1 | 9.2 | 5 s | 63 | 191 | 1,411 |
| 3,500,000 | 0.9 | 5.2 | 39 | 31 | 5.2 | 2.2 | 50 | 124 | 1.1 | 29 | 6 s | 75 | 197 | 1,518 |
| 3,750,000 | 1.1 | 6.5 | 40 | 33 | 5.5 | 2.4 | 55 | 135 | 1.2 | 20 | 5 s | 63 | 203 | 1,626 |
| 4,000,000 | 0.7 | 6.6 | 41 | 35 | 5.7 | 2.4 | 56 | 144 | 1.1 | 25 | 5 s | 71 | 187 | 1,734 |
| 4,250,000 | 0.9 | 7.3 | 52 | 37 | 6.3 | 2.5 | 60 | 154 | 1.2 | 14 | 5 s | 60 | 184 | 1,849 |
| 4,500,000 | 0.8 | 6.5 | 37 | 38 | 6.2 | 2.9 | 64 | 160 | 1.2 | 39 | 6 s | 72 | 185 | 1,949 |
| 4,750,000 | 0.9 | 5.8 | 36 | 41 | 6.7 | 2.7 | 67 | 171 | 1.4 | 25 | 5 s | 70 | 191 | 2,057 |
| 5,000,000 | 0.9 | 5.9 | 35 | 43 | 7.2 | 2.6 | 70 | 177 | 1.3 | 22 | 5 s | 54 | 195 | 2,165 |

</details>

## How it was measured

- **Machine**: Apple M2, Docker 29.9.3, a MacBook Air. A server with a slower disk or processor gives other numbers. Compare the steps and the kinds with each other rather than with numbers from somewhere else.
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
