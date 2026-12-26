#!/usr/bin/env python3
"""Compare Speir with the real Elasticsearch.

    tests/compat.py                              check Speir against the recorded answers
    tests/compat.py --record localhost:9200      record the answers of a real Elasticsearch (golden.json)

Every request must give the same answer as Elasticsearch, or a clear error if it's listed as unsupported.
A different answer without an error is always a failure.
"""
import argparse, datetime as dt, json, math, pathlib, random, sys
from server import Client, JSON, NDJSON, ROOT, Server
sys.path.insert(0, str(ROOT / 'examples')); import run as examples

GOLDEN = pathlib.Path(__file__).with_name('golden.json')
P = '/products'

# ---- data -----------------------------------------------------------------------------------------------------------
def products(n=3000):
    """The same products every time. Words follow a Zipf-like curve, as in real text."""
    r = random.Random(42)
    syllables = 'ba ce di fo gu ha je ki lo mu na pe qui ro su ta ve wi xo yu zar bre cli dro fla gri plo sta tre'.split()
    known = 'wireless keyboard bluetooth stainless mechanical headphones waterproof ergonomic telescope accordion running runner studies the and'.split()
    words = known + sorted({''.join(r.choices(syllables, k=r.randint(2, 4))) for _ in range(1500)})
    weights = [1 / (i + 6) ** 0.9 for i in range(len(words))]
    text = lambda a, b: ' '.join(r.choices(words, weights, k=r.randint(a, b))).capitalize()
    categories = ['Kitchen', 'Toys', 'Books', 'Garden', 'Office', 'Pets', 'Music']
    for i in range(1, n + 1):
        d = {'id': str(i), 'title': text(2, 8), 'description': text(8, 60) + '.', 'category': r.choices(categories, [7, 6, 5, 4, 3, 2, 1])[0],
             'tags': r.sample(['new', 'sale', 'eco', 'gift', 'pro', 'mini'], r.randint(0, 3)), 'stock': r.randint(-3, 400), 'rating': round(r.uniform(1, 5), 1),
             'in_stock': r.random() < 0.8, 'created_at': f'{r.randint(2020, 2025)}-{r.randint(1, 12):02}-{r.randint(1, 28):02}T{r.randint(0, 23):02}:{r.randint(0, 59):02}:00Z',
             'maker': {'name': r.choice(['Lumo', 'Woody Wood', 'Acme']), 'country': r.choice(['NO', 'IT', 'US'])}}
        if r.random() < 0.9: d['price'] = round(r.lognormvariate(3.4, 0.9), 2)
        if r.random() < 0.3: d['note'] = text(1, 12)
        if r.random() < 0.7: d['brand'] = r.choice(['Alpha', 'Beta', 'Gamma', 'Delta', 'alpha'])
        yield d

MAPPING = {'mappings': {'properties': {
    'id': {'type': 'keyword'}, 'title': {'type': 'text', 'fields': {'raw': {'type': 'keyword'}, 'en': {'type': 'text', 'analyzer': 'english'}}}, 'description': {'type': 'text'}, 'note': {'type': 'text'},
    'brand': {'type': 'keyword'}, 'category': {'type': 'keyword'}, 'tags': {'type': 'keyword'}, 'price': {'type': 'double'}, 'rating': {'type': 'float'}, 'stock': {'type': 'integer'},
    'in_stock': {'type': 'boolean'}, 'created_at': {'type': 'date'}, 'maker': {'properties': {'name': {'type': 'text'}, 'country': {'type': 'keyword'}}}}}}

# ---- what to compare in each response -------------------------------------------------------------------------------
def total(r): return r['hits']['total']['value']
def ids(r): return [h['_id'] for h in r['hits']['hits']]
def ranked(r): return {'total': total(r), 'ranked': [[h['_id'], h['_score']] for h in r['hits']['hits']]}
def sources(r): return [h.get('_source') for h in r['hits']['hits']]
def ordered(r): return [[h['_id'], h['sort']] for h in r['hits']['hits']]
def whole(r):
    """Everything in the answer except what depends on the server."""
    # (Elasticsearch lists the names of queries in one order today and in another tomorrow.)
    if isinstance(r, dict): return {k: sorted(v) if k == 'matched_queries' and isinstance(v, list) else whole(v) for k, v in r.items() if k not in ('took', '_shards', '_index', 'terminated_early', '_scroll_id', 'pit_id')}
    return [whole(v) for v in r] if isinstance(r, list) else r
def aggs(r): return r['aggregations']
def written(r): return {k: r.get(k) for k in ('_id', '_version', 'result')}
def bulk(r): return {'errors': r['errors'], 'items': [{a: [v['status'], v.get('result')] for a, v in i.items()} for i in r['items']]}
def ok(r): return True

CASES = []
def case(name, method, path, body=None, get=ok, ctype=JSON, supported=True): CASES.append((name, method, path, body, get, ctype, supported))
def search(name, body, get=ranked, **kw): case(name, 'POST', f'{P}/_search', {'track_total_hits': True, **body}, get, **kw)
def query(name, q, **kw): search(f'query: {name}', {'query': q, 'size': 10}, **kw)
def agg(name, a, q=None, **kw): search(f'agg: {name}', {'size': 0, 'query': q or {'range': {'price': {'gte': 10, 'lt': 60}}}, 'aggs': {'x': a}}, aggs, **kw)

# ---- queries --------------------------------------------------------------------------------------------------------
mm = {'multi_match': {'query': 'telescope', 'fields': ['title', 'description']}}
query('match_all', {'match_all': {}})
query('match_none', {'match_none': {}})
query('match', {'match': {'title': 'wireless keyboard'}})
query('match on description', {'match': {'description': 'accordion telescope waterproof'}})
query('match is case-insensitive', {'match': {'title': 'WIRELESS'}})
query('match on a field few records have', {'match': {'note': 'telescope wireless'}})
query('match fuzzy on a field few records have', {'match': {'note': {'query': 'telescpe', 'fuzziness': 'AUTO'}}})
query('match operator and', {'match': {'description': {'query': 'wireless keyboard', 'operator': 'and'}}})
query('match minimum_should_match 2', {'match': {'description': {'query': 'wireless keyboard bluetooth', 'minimum_should_match': 2}}})
query('match minimum_should_match 70%', {'match': {'description': {'query': 'wireless keyboard bluetooth', 'minimum_should_match': '70%'}}})
query('match minimum_should_match -1', {'match': {'description': {'query': 'wireless keyboard bluetooth', 'minimum_should_match': '-1'}}})
query('match boost', {'match': {'title': {'query': 'telescope', 'boost': 2.5}}})
query('match fuzziness 1', {'match': {'title': {'query': 'telescpe', 'fuzziness': 1}}})
query('match fuzziness AUTO', {'match': {'title': {'query': 'telescpe', 'fuzziness': 'AUTO'}}})
query('match fuzziness AUTO, two typos', {'match': {'title': {'query': 'telscpe', 'fuzziness': 'AUTO'}}})
query('match fuzziness AUTO, swapped letters', {'match': {'title': {'query': 'wierless keybaord', 'fuzziness': 'AUTO'}}})
query('match fuzziness AUTO, exact word', {'match': {'title': {'query': 'wireless', 'fuzziness': 'AUTO'}}})
query('match fuzziness AUTO, short words', {'match': {'title': {'query': 'ba bace', 'fuzziness': 'AUTO'}}})
query('match fuzziness, prefix_length', {'match': {'title': {'query': 'telescpe', 'fuzziness': 1, 'prefix_length': 3}}})
query('match on a keyword field', {'match': {'category': 'Kitchen'}})
query('match on a number', {'match': {'stock': 12}})
query('match on an unmapped field', {'match': {'nope': 'x'}})
query('match with no words', {'match': {'title': '!!!'}})
query('english analyzer: stemming', {'match': {'title.en': 'run study'}})
query('english analyzer: stop words', {'match': {'title.en': 'the keyboards'}})
query('multi_match', mm)
query('multi_match boosts (title^3)', {'multi_match': {'query': 'telescope wireless', 'fields': ['title^3', 'description']}})
query('multi_match tie_breaker', {'multi_match': {'query': 'telescope wireless', 'fields': ['title', 'description'], 'tie_breaker': 0.3}})
query('multi_match fuzziness AUTO', {'multi_match': {'query': 'telescpe wireles', 'fields': ['title^3', 'maker.name^2', 'description'], 'fuzziness': 'AUTO'}})
query('multi_match operator and', {'multi_match': {'query': 'telescope wireless', 'fields': ['title', 'description'], 'operator': 'and'}})
query('multi_match most_fields', {'multi_match': {'query': 'telescope wireless', 'type': 'most_fields', 'fields': ['title', 'title.en', 'description']}})
query('multi_match phrase', {'multi_match': {'query': 'wireless keyboard', 'type': 'phrase', 'fields': ['title', 'description']}})
query('multi_match phrase_prefix', {'multi_match': {'query': 'wireless key', 'type': 'phrase_prefix', 'fields': ['title', 'description']}})
query('multi_match bool_prefix', {'multi_match': {'query': 'mechanical key', 'type': 'bool_prefix', 'fields': ['title', 'description']}})
query('multi_match cross_fields and', {'multi_match': {'query': 'telescope keyboard', 'type': 'cross_fields', 'operator': 'and', 'fields': ['title', 'description']}})
query('match_phrase', {'match_phrase': {'description': 'wireless keyboard'}})
query('match_phrase slop', {'match_phrase': {'description': {'query': 'wireless keyboard', 'slop': 2}}})
for q, slop in (('wireless keyboard', 1), ('keyboard wireless', 2), ('the wireless', 4), ('wireless bluetooth keyboard', 6), ('the running keyboard and', 30)): query(f'match_phrase slop {slop}: {q}', {'match_phrase': {'description': {'query': q, 'slop': slop}}})
query('match_phrase slop, the same word twice', {'match_phrase': {'description': {'query': 'the wireless the', 'slop': 3}}}, supported=False)
query('match_phrase, the same word twice', {'match_phrase': {'description': 'the and the'}})
query('multi_match phrase slop', {'multi_match': {'query': 'wireless keyboard', 'type': 'phrase', 'slop': 3, 'fields': ['title^2', 'description']}})
query('multi_match cross_fields or', {'multi_match': {'query': 'telescope keyboard', 'type': 'cross_fields', 'fields': ['title^2', 'description']}})
query('match_phrase_prefix', {'match_phrase_prefix': {'title': 'wireless key'}})
query('match_phrase_prefix, one word', {'match_phrase_prefix': {'title': 'key'}})
query('match_phrase_prefix, one letter', {'match_phrase_prefix': {'description': 'wireless b'}})
query('match_phrase_prefix max_expansions', {'match_phrase_prefix': {'description': {'query': 'the b', 'max_expansions': 5}}})
query('match_phrase_prefix slop', {'match_phrase_prefix': {'description': {'query': 'wireless b', 'slop': 3}}})
query('match_phrase_prefix, no such word', {'match_phrase_prefix': {'title': 'wireless zzzz'}})
query('match_bool_prefix', {'match_bool_prefix': {'title': 'wireless key'}})
query('term keyword', {'term': {'category': 'Kitchen'}})
query('term keyword few records have', {'term': {'brand': 'Alpha'}})
query('term on a list', {'term': {'tags': 'eco'}})
query('term keyword is exact', {'term': {'category': 'kitchen'}})
query('term {value, boost}', {'term': {'category': {'value': 'Kitchen', 'boost': 3}}})
query('term case_insensitive', {'term': {'brand': {'value': 'ALPHA', 'case_insensitive': True}}})
query('term on text', {'term': {'title': 'telescope'}})
query('term boolean', {'term': {'in_stock': True}})
query('term float', {'term': {'rating': 4.5}})
query('term date', {'term': {'created_at': '2023-05-05'}})
query('terms', {'terms': {'category': ['Kitchen', 'Toys']}})
query('terms on a list', {'terms': {'tags': ['eco', 'gift']}})
query('terms on numbers', {'terms': {'stock': [1, 2, 3]}})
query('sub-field title.raw', {'prefix': {'title.raw': 'Wire'}})
query('object field', {'term': {'maker.country': 'NO'}})
query('range number', {'range': {'price': {'gte': 10, 'lt': 20}}})
query('range open-ended', {'range': {'price': {'gt': 100}}})
query('range integer with fractions', {'range': {'stock': {'gt': 10.5, 'lte': 20.5}}})
query('range negative', {'range': {'stock': {'lt': 0}}})
query('range date', {'range': {'created_at': {'gte': '2023-01-01T00:00:00Z', 'lt': '2024-01-01T00:00:00Z'}}})
query('range date, day rounding', {'range': {'created_at': {'gt': '2023-01-10', 'lte': '2023-03-05'}}})
query('range date, year only', {'range': {'created_at': {'gte': '2023', 'lte': '2023'}}})
query('range date, month only', {'range': {'created_at': {'gte': '2023-03', 'lte': '2023-05'}}})
query('range date, whole year', {'range': {'created_at': {'gte': '2023', 'lte': '2023||/y'}}})
query('range date math', {'range': {'created_at': {'gte': '2024-06-15||-1y/M', 'lt': '2024-06-15||/M'}}})
query('range date with offset', {'range': {'created_at': {'gte': '2023-01-01T00:00:00+05:00', 'lt': '2023-02-01T00:00:00-05:00'}}})
query('range now', {'range': {'created_at': {'gte': 'now-100y', 'lt': 'now+1d/d'}}})
query('range epoch millis', {'range': {'created_at': {'gte': 1672531200000}}})
query('range keyword', {'range': {'category': {'gte': 'G', 'lt': 'O'}}})
query('prefix', {'prefix': {'title': {'value': 'tele'}}})
query('wildcard', {'wildcard': {'title': {'value': 'tel*pe'}}})
query('wildcard case_insensitive', {'wildcard': {'category': {'value': 'k*N', 'case_insensitive': True}}})
query('prefix case_insensitive', {'prefix': {'title.raw': {'value': 'wIRE', 'case_insensitive': True}}})
query('wildcard ?', {'wildcard': {'title': {'value': 't?lescope'}}})
query('wildcard keyword', {'wildcard': {'category': {'value': '*o*'}}})
query('regexp', {'regexp': {'title': {'value': 'teles.*'}}})
query('regexp alternatives', {'regexp': {'title': {'value': '(tele|micro)[a-z]{3,5}'}}})
query('fuzzy', {'fuzzy': {'title': {'value': 'telescpe', 'fuzziness': 1}}})
query('exists', {'exists': {'field': 'brand'}})
query('exists on text', {'exists': {'field': 'title'}})
query('exists on an object', {'exists': {'field': 'maker'}})
query('exists on an empty list', {'exists': {'field': 'tags'}})
query('missing field', {'bool': {'must_not': [{'exists': {'field': 'brand'}}]}})
query('ids', {'ids': {'values': ['1', '2', '3', 'none']}})
query('bool, all four parts', {'bool': {'must': [mm], 'filter': [{'term': {'in_stock': True}}], 'must_not': [{'term': {'category': 'Toys'}}], 'should': [{'term': {'category': 'Books'}}]}})
query('bool, should only', {'bool': {'should': [{'term': {'category': 'Books'}}, {'match': {'title': 'telescope'}}]}})
query('bool, minimum_should_match 2', {'bool': {'should': [{'term': {'category': 'Books'}}, {'term': {'in_stock': True}}, {'match': {'title': 'telescope'}}], 'minimum_should_match': 2}})
query('bool, should is optional beside a filter', {'bool': {'filter': [{'term': {'category': 'Books'}}], 'should': [{'match': {'title': 'telescope'}}]}})
query('bool, filter only', {'bool': {'filter': {'term': {'category': 'Books'}}}})
query('bool, must_not only', {'bool': {'must_not': {'term': {'category': 'Books'}}}})
query('bool, empty', {'bool': {}})
query('bool boost', {'bool': {'must': [mm], 'boost': 2}})
query('constant_score', {'constant_score': {'filter': {'term': {'category': 'Toys'}}, 'boost': 1.5}})
query('dis_max', {'dis_max': {'queries': [{'match': {'title': 'telescope'}}, {'match': {'description': 'telescope'}}], 'tie_breaker': 0.4}})
query('query_string', {'query_string': {'query': 'title:telescope AND category:Kitchen'}})
query('simple_query_string', {'simple_query_string': {'query': 'telescope + wireless', 'fields': ['description']}})
query('boosting', {'boosting': {'positive': mm, 'negative': {'term': {'category': 'Toys'}}, 'negative_boost': 0.5}})
query('function_score', {'function_score': {'query': mm, 'field_value_factor': {'field': 'rating'}}})
query('script_score', {'script_score': {'query': mm, 'script': {'source': "doc['rating'].value"}}})

# ---- search options -------------------------------------------------------------------------------------------------
SORT = [{'price': 'asc'}, {'id': 'asc'}]
search('option: sort, from, size', {'query': mm, 'sort': SORT, 'from': 20, 'size': 10}, ordered)
search('option: sort descending', {'query': mm, 'sort': [{'price': {'order': 'desc'}}, 'id']}, ordered)
search('option: sort missing _first', {'query': mm, 'sort': [{'price': {'order': 'asc', 'missing': '_first'}}, 'id'], 'size': 60}, ordered)
search('option: sort missing _last', {'query': mm, 'sort': [{'price': {'order': 'desc', 'missing': '_last'}}, 'id'], 'from': 100, 'size': 400}, ordered)
search('option: sort by date', {'query': mm, 'sort': [{'created_at': 'desc'}, {'id': 'asc'}]}, ordered)
search('option: sort by keyword', {'query': mm, 'sort': [{'brand': 'asc'}, {'id': 'desc'}], 'size': 200}, ordered)
search('option: sort by a list, min', {'sort': [{'tags': 'asc'}, 'id'], 'size': 50}, ordered)
search('option: sort by a list, max', {'sort': [{'tags': 'desc'}, 'id'], 'size': 50}, ordered)
search('option: sort by boolean', {'query': mm, 'sort': ['in_stock', 'id']}, ordered)
search('option: sort by _score', {'query': mm, 'sort': ['_score', {'id': 'asc'}]}, ids)
search('option: search_after', {'query': mm, 'sort': SORT, 'size': 5, 'search_after': [20.5, '5']}, ordered)
search('option: search_after descending', {'query': mm, 'sort': [{'created_at': 'desc'}, {'id': 'desc'}], 'size': 5, 'search_after': [1672531200000, '5']}, ordered)
search('option: _source list', {'query': mm, 'sort': SORT, 'size': 3, '_source': ['title', 'maker.*']}, sources)
search('option: _source excludes', {'query': mm, 'sort': SORT, 'size': 3, '_source': {'excludes': ['desc*', 'maker.name']}}, sources)
search('option: _source false', {'query': mm, 'sort': SORT, 'size': 3, '_source': False}, sources)
search('option: post_filter', {'query': mm, 'post_filter': {'term': {'category': 'Toys'}}, 'aggs': {'c': {'terms': {'field': 'category'}}}}, lambda r: [total(r), aggs(r)])
search('option: min_score', {'query': mm, 'min_score': 3}, ranked)
search('option: size 0', {'size': 0}, ranked)
case('option: scroll, the first page', 'POST', f'{P}/_search?scroll=1m', {'query': mm, 'sort': SORT, 'size': 5, 'aggs': {'c': {'terms': {'field': 'category'}}}}, whole)
for name, more in {'size 0': {'size': 0}, 'from': {'from': 5}, 'search_after': {'sort': ['id'], 'search_after': ['5']}, 'collapse': {'collapse': {'field': 'brand'}}, 'track_total_hits': {'track_total_hits': False}, 'too large': {'size': 10001}}.items(): case(f'option: scroll with {name}', 'POST', f'{P}/_search?scroll=1m', more)
case('option: scroll for too long', 'POST', f'{P}/_search?scroll=2d', {})
case('option: the next page of no scroll', 'POST', '/_search/scroll', {})
case('option: a scroll that never was', 'POST', '/_search/scroll', {'scroll_id': 'nope'})
case('option: slice without a scroll', 'POST', f'{P}/_search', {'slice': {'id': 0, 'max': 2}})
case('option: slice by a field', 'POST', f'{P}/_search?scroll=1m', {'slice': {'field': 'stock', 'id': 0, 'max': 2}}, supported=False)
case('option: point in time without keep_alive', 'POST', f'{P}/_pit')
case('option: _shard_doc', 'POST', f'{P}/_search', {'sort': ['price', '_shard_doc'], 'size': 3}, ids)
search('option: window over 10,000', {'from': 9999, 'size': 10}, ok)
search('option: sort by text', {'sort': ['title']}, ok)
search('option: sort by an unmapped field', {'sort': ['nope']}, ok)
search('option: unknown option', {'nope': 1}, ok)
search('option: unknown query', {'query': {'nope': {}}}, ok)
search('option: bad date', {'query': {'range': {'created_at': {'gte': 'yesterday'}}}}, ok)
search('option: bad number', {'query': {'term': {'price': 'cheap'}}}, ok)
search('option: fields', {'query': mm, 'sort': SORT, 'size': 3, 'fields': ['title']}, whole)
search('option: highlight', {'query': mm, 'highlight': {'fields': {'title': {}}}}, whole)
search('option: collapse', {'query': mm, 'collapse': {'field': 'category'}}, whole)
search('option: suggest', {'suggest': {'s': {'text': 'telescpe', 'term': {'field': 'title'}}}, 'size': 0}, whole)

# ---- aggregations ---------------------------------------------------------------------------------------------------
agg('terms', {'terms': {'field': 'category'}})
agg('terms, size', {'terms': {'field': 'category', 'size': 3}})
agg('terms on a list', {'terms': {'field': 'tags'}})
agg('terms on a number', {'terms': {'field': 'stock', 'size': 5}})
agg('terms on a boolean', {'terms': {'field': 'in_stock'}})
agg('terms by key', {'terms': {'field': 'category', 'order': {'_key': 'desc'}, 'size': 4}})
# Elasticsearch's sum_other_doc_count leaves out some of the dropped buckets here; Speir counts them all.
search('agg: terms, min_doc_count', {'size': 0, 'aggs': {'x': {'terms': {'field': 'stock', 'min_doc_count': 9, 'size': 100}}}}, lambda r: r['aggregations']['x']['buckets'])
agg('terms + sub-aggs', {'terms': {'field': 'category', 'size': 5}, 'aggs': {'p': {'avg': {'field': 'price'}}, 'b': {'terms': {'field': 'brand'}}}})
agg('terms on an unmapped field', {'terms': {'field': 'nope'}})
agg('terms, no matches', {'terms': {'field': 'category'}}, {'match_none': {}})
for m in ('avg', 'min', 'max', 'sum', 'stats', 'value_count'): agg(m, {m: {'field': 'price'}})
agg('stats, no matches', {'stats': {'field': 'price'}}, {'match_none': {}})
agg('avg, no matches', {'avg': {'field': 'price'}}, {'match_none': {}})
agg('max on a date', {'max': {'field': 'created_at'}})
agg('min on an integer', {'min': {'field': 'stock'}})
agg('value_count on a list', {'value_count': {'field': 'tags'}})
agg('cardinality', {'cardinality': {'field': 'category'}})
agg('range', {'range': {'field': 'price', 'ranges': [{'to': 20}, {'from': 20, 'to': 40}, {'from': 40}]}})
agg('range with keys', {'range': {'field': 'stock', 'ranges': [{'key': 'low', 'to': 20}, {'key': 'high', 'from': 20}]}, 'aggs': {'r': {'max': {'field': 'rating'}}}})
agg('histogram', {'histogram': {'field': 'price', 'interval': 10}})
agg('histogram, gaps', {'histogram': {'field': 'price', 'interval': 0.5}}, {'range': {'price': {'gte': 100}}})
agg('histogram, min_doc_count', {'histogram': {'field': 'price', 'interval': 10, 'min_doc_count': 1}}, {'match_all': {}})
# Elasticsearch has the same limit on buckets, for the whole answer. Without one, a request like these uses up the memory.
agg('histogram, too many buckets', {'histogram': {'field': 'price', 'interval': 0.0005}}, supported=False)
agg('histogram, too many buckets together', {'range': {'field': 'price', 'ranges': [{'from': 0}, {'to': 1000}]}, 'aggs': {'y': {'histogram': {'field': 'price', 'interval': 0.001}}}}, supported=False)
agg('histogram on an integer', {'histogram': {'field': 'stock', 'interval': 100}})
for i in ('year', 'quarter', 'month', 'week', 'day'): agg(f'date_histogram {i}', {'date_histogram': {'field': 'created_at', 'calendar_interval': i}}, mm)
agg('date_histogram 90d', {'date_histogram': {'field': 'created_at', 'fixed_interval': '90d'}, 'aggs': {'s': {'sum': {'field': 'price'}}}})
agg('filter', {'filter': {'term': {'in_stock': True}}, 'aggs': {'p': {'avg': {'field': 'price'}}}})
agg('filters', {'filters': {'filters': {'a': {'term': {'category': 'Toys'}}, 'b': {'term': {'category': 'Books'}}}}})
agg('filters, unnamed', {'filters': {'filters': [{'term': {'category': 'Toys'}}, {'match': {'title': 'telescope'}}]}})
agg('missing', {'missing': {'field': 'brand'}})
agg('avg on a keyword', {'avg': {'field': 'category'}})
agg('terms on text', {'terms': {'field': 'title'}})
for f in ('price', 'in_stock'): agg(f'date_histogram on {f}', {'date_histogram': {'field': f, 'fixed_interval': '1s'}})
agg('percentiles', {'percentiles': {'field': 'price', 'percents': [50]}})
agg('top_hits', {'top_hits': {'size': 1}})

# More of them. Those over everything are few enough values that Elasticsearch doesn't estimate.
few = {'range': {'price': {'gte': 90}}}
agg('percentiles, all', {'percentiles': {'field': 'price'}}, few); agg('percentiles, a list', {'percentiles': {'field': 'price', 'percents': [10, 99.9], 'keyed': False}}, few); agg('percentiles, no matches', {'percentiles': {'field': 'price'}}, {'match_none': {}})
agg('percentiles, hdr', {'percentiles': {'field': 'price', 'hdr': {'number_of_significant_value_digits': 3}}}, few, supported=False); agg('percentiles on a keyword', {'percentiles': {'field': 'brand'}}); agg('percentiles of dates', {'percentiles': {'field': 'created_at', 'percents': [50]}}, few)
agg('percentile_ranks', {'percentile_ranks': {'field': 'price', 'values': [100, 150.5]}}, few); agg('median_absolute_deviation', {'median_absolute_deviation': {'field': 'stock'}}, few); agg('boxplot', {'boxplot': {'field': 'price'}}, few)
agg('extended_stats', {'extended_stats': {'field': 'price', 'sigma': 3}}); agg('extended_stats, format', {'extended_stats': {'field': 'price', 'format': '#,##0.00'}}); agg('extended_stats, no matches', {'extended_stats': {'field': 'price'}}, {'match_none': {}})
agg('weighted_avg', {'weighted_avg': {'value': {'field': 'rating'}, 'weight': {'field': 'price', 'missing': 1}}}); agg('string_stats', {'string_stats': {'field': 'category', 'show_distribution': True}}); agg('matrix_stats', {'matrix_stats': {'fields': ['price', 'rating']}})
agg('top_metrics', {'top_metrics': {'metrics': [{'field': 'price'}, {'field': 'brand'}, {'field': 'created_at'}], 'sort': [{'price': 'desc'}], 'size': 2}})
agg('top_hits, sorted', {'terms': {'field': 'category', 'size': 2}, 'aggs': {'t': {'top_hits': {'size': 2, 'from': 1, 'sort': [{'price': 'desc'}, 'id'], '_source': ['title', 'price'], 'highlight': {'fields': {'title': {}}}, 'docvalue_fields': ['stock'], 'version': True}}}}, mm)
agg('top_hits, by score', {'terms': {'field': 'in_stock'}, 'aggs': {'t': {'top_hits': {'size': 3, '_source': False}}, 'm': {'max': {'field': 'price'}}}}, mm)
one = lambda *names, **kw: {n: {'terms': {'field': n, **kw}} for n in names}
agg('composite', {'composite': {'sources': [one('category'), one('brand')], 'size': 7}, 'aggs': {'p': {'avg': {'field': 'price'}}}}); agg('composite, the next page', {'composite': {'sources': [one('category'), one('brand')], 'size': 5, 'after': {'category': 'Garden', 'brand': 'Beta'}}})
agg('composite, missing, descending', {'composite': {'sources': [one('brand', missing_bucket=True, missing_order='last', order='desc'), {'m': {'date_histogram': {'field': 'created_at', 'calendar_interval': 'year', 'format': 'yyyy'}}}], 'size': 30}}); agg('composite, histogram', {'composite': {'sources': [{'h': {'histogram': {'field': 'price', 'interval': 25}}}, one('tags')]}})
agg('composite inside terms', {'terms': {'field': 'brand'}, 'aggs': {'c': {'composite': {'sources': [one('category')]}}}}); agg('composite, wrong after', {'composite': {'sources': [one('category')], 'after': {'nope': 1}}}); agg('composite, the same name twice', {'composite': {'sources': [one('category'), one('category')]}})
agg('multi_terms', {'multi_terms': {'terms': [{'field': 'category'}, {'field': 'in_stock'}], 'size': 4, 'order': {'_key': 'asc'}}}); agg('rare_terms', {'rare_terms': {'field': 'stock', 'max_doc_count': 1}}, few)
agg('significant_terms', {'significant_terms': {'field': 'category', 'min_doc_count': 1}}, few); agg('significant_terms, chi_square', {'significant_terms': {'field': 'tags', 'chi_square': {}}}, mm); agg('significant_text', {'significant_text': {'field': 'title', 'size': 5}}, mm); agg('significant_terms, background_filter', {'significant_terms': {'field': 'tags', 'min_doc_count': 1, 'background_filter': {'term': {'in_stock': True}}, 'gnd': {'background_is_superset': False}}}, mm)
agg('date_range', {'date_range': {'field': 'created_at', 'ranges': [{'to': '2022'}, {'from': '2022', 'to': '2024-06||/M', 'key': 'mid'}, {'from': '2024-06'}], 'format': 'yyyy-MM'}}); agg('date_range, time_zone', {'date_range': {'field': 'created_at', 'ranges': [{'from': '2023-07-01', 'to': '2023-07-02'}], 'time_zone': 'Europe/Amsterdam', 'keyed': True}})
agg('auto_date_histogram', {'auto_date_histogram': {'field': 'created_at', 'buckets': 12}, 'aggs': {'p': {'avg': {'field': 'price'}}}}); agg('adjacency_matrix', {'adjacency_matrix': {'filters': {'sale': {'term': {'tags': 'sale'}}, 'eco': {'term': {'tags': 'eco'}}, 'toy': {'term': {'category': 'Toys'}}}}})
agg('global', {'global': {}, 'aggs': {'n': {'value_count': {'field': 'id'}}}}); agg('sampler', {'sampler': {'shard_size': 20}, 'aggs': {'c': {'terms': {'field': 'category'}}}}, mm); agg('diversified_sampler', {'diversified_sampler': {'shard_size': 20, 'field': 'brand'}, 'aggs': {'c': {'terms': {'field': 'category'}}}}, mm)
for z in ('Europe/Amsterdam', '-05:00', 'Australia/Lord_Howe'): agg(f'date_histogram, {z}', {'date_histogram': {'field': 'created_at', 'calendar_interval': 'month', 'time_zone': z}}, few)
agg('date_histogram, offset, format, keyed', {'date_histogram': {'field': 'created_at', 'fixed_interval': '100d', 'offset': '-3h', 'format': 'yyyy-MM-dd HH', 'keyed': True, 'min_doc_count': 1}}, few); agg('date_histogram, bounds', {'date_histogram': {'field': 'created_at', 'calendar_interval': 'year', 'extended_bounds': {'min': '2018', 'max': '2027'}, 'format': 'yyyy'}})
agg('histogram, hard_bounds', {'histogram': {'field': 'price', 'interval': 10, 'offset': 5, 'hard_bounds': {'min': 20, 'max': 50}}}); agg('histogram, extended_bounds', {'histogram': {'field': 'price', 'interval': 50, 'extended_bounds': {'min': -100, 'max': 200}, 'order': {'_key': 'desc'}}})
agg('terms, include, exclude', {'terms': {'field': 'category', 'include': '[GKT].*', 'exclude': ['Toys']}}); agg('terms, a partition', {'terms': {'field': 'id', 'include': {'partition': 1, 'num_partitions': 20}, 'size': 30}}, few); agg('terms, missing', {'terms': {'field': 'brand', 'missing': 'none', 'show_term_doc_count_error': True}}); agg('terms, by another', {'terms': {'field': 'category', 'order': [{'s.max': 'desc'}, {'_key': 'asc'}]}, 'aggs': {'s': {'stats': {'field': 'price'}}}}); agg('terms, min_doc_count 0', {'terms': {'field': 'category', 'min_doc_count': 0}}, {'term': {'category': 'Toys'}})
agg('missing in a metric', {'avg': {'field': 'price', 'missing': 0}}, mm); agg('the kind in the names', {'terms': {'field': 'category'}, 'meta': {'a': 1}, 'aggs': {'p': {'percentiles': {'field': 'price', 'percents': [50]}}}}, {'match_none': {}})
search('agg: typed_keys', {'size': 0, 'aggs': {'a': {'terms': {'field': 'stock', 'size': 1}, 'aggs': {'c': {'cardinality': {'field': 'brand'}}}}, 'b': {'histogram': {'field': 'price', 'interval': 500}}, 'd': {'derivative': {'buckets_path': 'nope'}}}}, aggs)
case('agg: with typed_keys', 'POST', f'{P}/_search?typed_keys=true', {'size': 0, 'aggs': {'a': {'terms': {'field': 'category', 'size': 1}, 'aggs': {'c': {'cardinality': {'field': 'brand'}}}}, 'b': {'histogram': {'field': 'price', 'interval': 500}}, 'm': {'max_bucket': {'buckets_path': 'b>_count'}}}}, aggs)
# Those that work on the answers of others.
months = lambda **more: {'date_histogram': {'field': 'created_at', 'calendar_interval': 'quarter'}, 'aggs': {'p': {'avg': {'field': 'price'}}, **more}}
of = lambda kind, path='p', **more: {kind: {'buckets_path': path, **more}}
agg('derivative', months(d=of('derivative'), dd=of('derivative', 'd'), u=of('derivative', '_count', unit='day'))); agg('cumulative_sum, serial_diff', months(c=of('cumulative_sum', '_count', format='000'), s=of('serial_diff', lag=4))); agg('normalize', months(n=of('normalize', method='percent_of_sum', format='0.0%'), z=of('normalize', method='z-score')))
agg('bucket_sort', months(b={'bucket_sort': {'sort': [{'p': 'desc'}], 'size': 3}})); agg('bucket_sort, from', {'terms': {'field': 'category', 'size': 20}, 'aggs': {'p': {'max': {'field': 'price'}}, 'b': {'bucket_sort': {'sort': ['p'], 'from': 2, 'size': 2}}}})
def beside(name, first, **more): search(f'agg: {name}', {'size': 0, 'aggs': {'x': first, **more}}, aggs)
beside('avg, sum, min and max of buckets', months(), a=of('avg_bucket', 'x>p'), b=of('sum_bucket', 'x>_count'), c=of('min_bucket', 'x>p'), d=of('max_bucket', 'x>p', format='0.00')); beside('stats of buckets', months(), a=of('stats_bucket', 'x>p'), b=of('extended_stats_bucket', 'x>p'), c=of('percentiles_bucket', 'x>p', percents=[25, 50]))
beside('one bucket by its name', {'terms': {'field': 'category'}, 'aggs': {'s': {'terms': {'field': 'in_stock'}, 'aggs': {'p': {'sum': {'field': 'price'}}}}}}, a=of('max_bucket', "x['Toys']>s>p")); beside('a path to nothing', months(), a=of('avg_bucket', 'x>nope'))
gaps = lambda path, gap: {'date_histogram': {'field': 'created_at', 'calendar_interval': 'quarter'}, 'aggs': {'c': {'terms': {'field': 'category', 'size': 3}, 'aggs': {'p': {'max': {'field': 'price'}}}}, 'b': {'bucket_sort': {'sort': [{path: 'desc'}], 'size': 5, 'gap_policy': gap}}}}
for g in ('skip', 'insert_zeros'): agg(f"bucket_sort, a bucket that isn't always there, {g}", gaps("c['Toys'].p", g)); agg(f'bucket_sort, a bucket that is never there, {g}', gaps("c['nope']._count", g))
agg('bucket_sort, many numbers at once', gaps('c.p', 'skip')); beside('a path with a dot', months(), a=of('avg_bucket', 'x.p')); beside('a bucket that is not there', {'terms': {'field': 'category'}, 'aggs': {'s': {'terms': {'field': 'in_stock'}, 'aggs': {'p': {'sum': {'field': 'price'}}}}}}, a=of('max_bucket', "x['Nope']>s>p"))
agg('percentiles, one', {'percentiles': {'field': 'price', 'percents': 50}}, few); agg('percentiles, null', {'percentiles': {'field': 'price', 'percents': None}}, few); agg('percentiles, below 0', {'percentiles': {'field': 'price', 'tdigest': {'compression': -1}}}, few)
agg('date_range, numbers', {'date_range': {'field': 'created_at', 'format': 'yyyy||epoch_millis', 'ranges': [{'to': 2022}, {'from': 2022}]}}); agg('histogram, bounds and an offset', {'histogram': {'field': 'price', 'interval': 10, 'offset': 3, 'extended_bounds': {'min': -12, 'max': 131}}}, few)
search('agg: top_hits, fields of the request', {'size': 0, 'fields': ['price'], 'aggs': {'c': {'terms': {'field': 'category', 'size': 2}, 'aggs': {'t': {'top_hits': {'size': 1, 'sort': ['id'], '_source': False}}}}}}, aggs)
for k in ('bucket_script', 'bucket_selector'): agg(k, months(s={k: {'buckets_path': {'a': 'p'}, 'script': 'params.a > 40'}}))
agg('scripted_metric', {'scripted_metric': {'init_script': 'state.n = 0', 'map_script': 'state.n += 1', 'combine_script': 'return state.n', 'reduce_script': 'return states'}})

# ---- records --------------------------------------------------------------------------------------------------------
I = '/things'
def lines(*items): return ''.join(json.dumps(i) + '\n' for i in items)
def shown(name, id): case(f'doc:   {name}', 'GET', f'{I}/_doc/{id}', None, lambda r: [r['_version'], r['_source']])
def finds(name, q, ix=I): case(f'doc:   {name}', 'POST', f'{ix}/_search', {'query': q, 'sort': ['_doc']}, lambda r: sorted(ids(r)))
def now(): case('refresh', 'POST', f'{I}/_refresh')
case('index: create', 'PUT', I, {'mappings': {'properties': {'name': {'type': 'text', 'fields': {'raw': {'type': 'keyword'}}}, 'n': {'type': 'integer'}, 'addr': {'properties': {'city': {'type': 'keyword'}}}}}})
case('index: create twice', 'PUT', I)
case('index: HEAD', 'HEAD', I)
case('index: HEAD missing', 'HEAD', '/nope')
case('index: GET', 'GET', I, None, lambda r: r['things']['mappings'])
case('index: search missing', 'POST', '/nope/_search', {})
case('index: bad name', 'PUT', '/Bad*Name')
case('index: unknown type', 'PUT', '/bad', {'mappings': {'properties': {'a': {'type': 'nope'}}}})
case('index: conflicting mapping', 'PUT', f'{I}/_mapping', {'properties': {'n': {'type': 'keyword'}}})
case('index: add a field', 'PUT', f'{I}/_mapping', {'properties': {'late': {'type': 'keyword'}}})
case('doc: PUT', 'PUT', f'{I}/_doc/1', {'name': 'Red Lamp', 'n': 1, 'addr': {'city': 'Oslo'}, 'late': 'x'}, written)
case('doc: PUT again', 'PUT', f'{I}/_doc/1', {'name': 'Red Lamp', 'n': 5, 'addr': {'city': 'Oslo'}, 'late': 'x'}, written)
case('doc: PUT ?refresh=true', 'PUT', f'{I}/_doc/2?refresh=true', {'name': 'Blue Lamp', 'n': 2, 'addr': {'city': 'Rome'}}, written)
finds('visible at once', {'match': {'name': 'lamp'}})
shown('GET', 1)
case('doc: GET missing', 'GET', f'{I}/_doc/99')
case('doc: GET ?_source_includes', 'GET', f'{I}/_doc/1?_source_includes=addr.*', None, lambda r: r['_source'])
case('doc: _mget', 'POST', f'{I}/_mget', {'ids': ['1', '99']}, lambda r: [[d['_id'], d['found'], d.get('_source')] for d in r['docs']])
case('doc: POST without an id', 'POST', f'{I}_auto/_doc?refresh=true', {'a': 1}, lambda r: [r['result'], len(r['_id'])])
case('doc: _create', 'PUT', f'{I}/_create/3', {'name': 'New', 'n': 3}, written)
case('doc: _create existing', 'PUT', f'{I}/_create/3', {'name': 'x'})
shown('unchanged by the conflict', 3)
case('doc: op_type=create existing', 'PUT', f'{I}/_doc/3?op_type=create', {'name': 'x'})
case('doc: _update', 'POST', f'{I}/_update/1', {'doc': {'n': 22, 'addr': {'zip': '0150'}}}, written)
shown('_update keeps the other fields', 1)
case('doc: _update, no change', 'POST', f'{I}/_update/1', {'doc': {'n': 22}}, written)
case('doc: _update missing', 'POST', f'{I}/_update/98', {'doc': {'n': 3}})
case('doc: _update doc_as_upsert', 'POST', f'{I}/_update/4', {'doc': {'n': 3}, 'doc_as_upsert': True}, written)
case('doc: _update upsert', 'POST', f'{I}/_update/5', {'doc': {'n': 3}, 'upsert': {'n': 100}}, written)
shown('upsert used', 5)
case('doc: _update script', 'POST', f'{I}/_update/3', {'script': {'source': 'ctx._source.n += 5'}})
case('doc: _bulk', 'POST', f'{I}/_bulk', lines({'index': {'_id': '10'}}, {'name': 'Green Desk', 'n': 10}, {'index': {'_id': '11'}}, {'name': 'Oak Desk', 'n': 11}, {'update': {'_id': '10'}}, {'doc': {'n': 100}},
     {'delete': {'_id': '11'}}, {'delete': {'_id': '97'}}, {'create': {'_id': '10'}}, {'n': 0}, {'index': {'_id': '12'}}, {'n': 'not a number'}, {'update': {'_id': '96'}}, {'doc': {'n': 1}}), bulk, NDJSON)
shown('bulk update keeps the other fields', 10)
case('doc: _bulk with PUT', 'PUT', '/_bulk?refresh=true', lines({'index': {'_index': 'things', '_id': '13'}}, {'name': 'Pine Desk'}), bulk, NDJSON)
case('doc: _bulk, malformed', 'POST', f'{I}/_bulk', '{"index":{"_id":"14"}}\n{"n":\n', bulk, NDJSON, supported=None)
case('doc: _bulk, unknown action', 'POST', f'{I}/_bulk', lines({'nope': {'_id': '14'}}, {'n': 1}), bulk, NDJSON)
case('doc: bad value', 'PUT', f'{I}/_doc/15', {'n': 'many'})
case('doc: integer out of range', 'PUT', f'{I}/_doc/15', {'n': 3000000000})
case('doc: object into a plain field', 'PUT', f'{I}/_doc/15', {'n': {'a': 1}})
case('doc: number as text is converted', 'PUT', f'{I}/_doc/16', {'n': '42', 'name': 7}, written)
case('doc: null is ignored', 'PUT', f'{I}/_doc/17', {'n': None, 'name': [None, 'chair']}, written)
case('doc: new fields', 'PUT', f'{I}/_doc/20', {'name': 'New', 'colour': 'teal green', 'weight': 1.5, 'count': 3, 'ok': True, 'when': '2024-02-03', 'deep': {'er': {'x': 'y z'}}}, written)
now()
case('index: GET _mapping after new fields', 'GET', f'{I}/_mapping', None, lambda r: r['things']['mappings'])
finds('new text field', {'match': {'colour': 'teal'}}); finds('its .keyword', {'term': {'colour.keyword': 'teal green'}}); finds('new date field', {'range': {'when': {'gte': '2024-02-01', 'lt': '2024-02-04'}}})
finds('new nested object', {'match': {'deep.er.x': 'z'}}); finds('sub-field', {'term': {'name.raw': 'Red Lamp'}}); finds('converted number', {'term': {'n': 42}}); finds('exists skips null', {'exists': {'field': 'n'}})
case('doc: _delete_by_query', 'POST', f'{I}/_delete_by_query?refresh=true', {'query': {'match': {'name': 'desk'}}}, lambda r: [r['total'], r['deleted']])
finds('deleted ones are gone', {'match': {'name': 'desk'}})
case('doc: DELETE', 'DELETE', f'{I}/_doc/1', None, written)
case('doc: DELETE again', 'DELETE', f'{I}/_doc/1', None, lambda r: r['result'])
# The version of a deleted record is remembered for a minute.
case('doc: PUT after DELETE', 'PUT', f'{I}/_doc/1', {'n': 1}, lambda r: r['result'])
case('doc: odd id', 'PUT', f'{I}/_doc/a%2Fb%20c%C3%A9', {'n': 1}, written)
shown('odd id', 'a%2Fb%20c%C3%A9')
case('doc: _update_by_query', 'POST', f'{I}/_update_by_query?refresh=true', {'query': {'match': {'name': 'chair'}}}, whole)
case('doc: _update_by_query, version', 'GET', f'{I}/_doc/17', None, lambda r: [r['_version'], r['_source']])
case('doc: _update_by_query with a script', 'POST', f'{I}/_update_by_query', {'script': 'ctx._source.n = 1', 'query': {'term': {'n': -1}}})
case('doc: _update_by_query, throttled', 'POST', f'{I}/_update_by_query?requests_per_second=5', {'query': {'term': {'n': -1}}})
case('doc: _delete_by_query without a query', 'POST', f'{I}/_delete_by_query', {})
case('doc: arrays of objects', 'PUT', f'{I}/_doc/30?refresh=true', {'items': [{'sku': 'a', 'qty': 1}, {'sku': 'b', 'qty': 9}]}, written)
finds('arrays of objects are flattened', {'bool': {'must': [{'term': {'items.sku.keyword': 'a'}}, {'term': {'items.qty': 9}}]}})

case('doc: _reindex', 'POST', '/_reindex?refresh=true', {'source': {'index': 'things', 'query': {'exists': {'field': 'n'}}}, 'dest': {'index': 'copy'}}, whole)
# A name is a number in one of them, and which record is copied first depends on how the index was merged.
case('doc: what names are in the copy', 'PUT', '/copy/_mapping', {'properties': {'name': {'type': 'text', 'fields': {'keyword': {'type': 'keyword'}}}}})
case('doc: _reindex again', 'POST', '/_reindex?refresh=true', {'source': {'index': 'things'}, 'dest': {'index': 'copy', 'op_type': 'create'}, 'conflicts': 'proceed'}, whole)
case('doc: _reindex, by version', 'POST', '/_reindex?refresh=true', {'source': {'index': 'things', '_source': ['name']}, 'dest': {'index': 'copy', 'version_type': 'external_gte'}}, lambda r: [r['updated'], r['version_conflicts']])
case('doc: _reindex, what it copied', 'POST', '/copy/_search', {'size': 100, 'sort': [{'name.keyword': {'order': 'asc', 'unmapped_type': 'keyword'}}, '_doc'], 'version': True}, lambda r: sorted([h['_id'], h['_version'] if h['_id'] not in ('1', '3') else 'was deleted once', h['_source']] for h in r['hits']['hits']))
case('doc: _reindex into itself', 'POST', '/_reindex', {'source': {'index': 'things'}, 'dest': {'index': 'things'}})
case('doc: _reindex from a pattern', 'POST', '/_reindex?refresh=true', {'source': {'index': 'thing*'}, 'dest': {'index': 'copy'}}, whole)
case('doc: _reindex, remote', 'POST', '/_reindex', {'source': {'index': 'things', 'remote': {'host': 'http://localhost:1'}}, 'dest': {'index': 'copy'}}, supported=None)
case('doc: the copy goes', 'DELETE', '/copy')
# ---- the rest of the API --------------------------------------------------------------------------------------------
case('api: _count', 'POST', f'{P}/_count', {'query': {'term': {'category': 'Toys'}}}, lambda r: r['count'])
case('api: _count everything', 'GET', f'{P}/_count', None, lambda r: r['count'])
case('api: GET _search with a body', 'GET', f'{P}/_search', {'track_total_hits': True, 'query': {'term': {'category': 'Toys'}}}, ranked)
case('api: _search?size=', 'GET', f'{P}/_search?size=2&from=1&_source=title', None, sources)
case('api: _search, unknown parameter', 'GET', f'{P}/_search?sizee=2')
case('api: _search, invalid JSON', 'POST', f'{P}/_search', '{"query":')
case('api: _msearch', 'POST', f'{P}/_msearch', lines({}, {'size': 0, 'track_total_hits': True, 'query': {'term': {'category': 'Toys'}}}, {'index': 'nope'}, {}, {'index': 'things'}, {'sort': ['name']}), lambda r: [total(x) if 'hits' in x else x['status'] for x in r['responses']], NDJSON)
case('api: _msearch, one malformed', 'POST', f'{P}/_msearch', lines({}, {}, {}, {'query': {'nope': {}}}), ok, NDJSON)
tokens = lambda r: [[t['token'], t['start_offset'], t['end_offset'], t['position']] for t in r['tokens']]
case('api: _analyze standard', 'POST', '/_analyze', {'analyzer': 'standard', 'text': "Red LAMPS, don't 3.5mm wi-fi x_y café 日本語 👍 e.g. AT&T 👨‍👩‍👧 🇳🇴🇸🇪 ❤️ → © #️⃣"}, tokens)
case('api: _analyze english', 'POST', '/_analyze', {'analyzer': 'english', 'text': "The Studies of running shoes' and the runner's generalizations, James’s"}, tokens)
case('api: _analyze whitespace', 'POST', '/_analyze', {'analyzer': 'whitespace', 'text': 'Red-Lamps, x'}, tokens)
case('api: _cluster/health', 'GET', '/_cluster/health', None, lambda r: r['timed_out'])
case('api: _cat/indices', 'GET', '/_cat/indices?format=json', None, lambda r: sorted(i['index'] for i in r if i['index'] in INDEXES))
case('index: custom analyzer', 'PUT', '/custom', {'settings': {'analysis': {'analyzer': {'a': {'type': 'custom', 'tokenizer': 'whitespace', 'filter': ['lowercase', 'asciifolding']}}}}, 'mappings': {'properties': {'t': {'type': 'text', 'analyzer': 'a'}}}})
case('api: _analyze custom', 'POST', '/custom/_analyze', {'analyzer': 'a', 'text': 'Crème-Brûlée TO GO'}, tokens)
case('doc: custom analyzer', 'PUT', '/custom/_doc/1?refresh=true', {'t': 'Crème-Brûlée TO GO'}, written)
finds('custom analyzer finds', {'match': {'t': 'CREME-BRULEE'}}, '/custom')
# A field with its own analyzer that appears in the middle of a batch, whose other lines touch the same record.
case('doc: new analyzed field in the middle of a batch', 'POST', '/custom/_bulk?refresh=true', lines({'index': {'_id': '5'}}, {'a': 1}, {'index': {'_id': '5'}}, {'a': 2, 'fresh': 'some words'}, {'update': {'_id': '5'}}, {'doc': {'more': 'text'}}, {'create': {'_id': '5'}}, {'a': 9}), bulk, NDJSON)
case('doc: ...one record is left', 'POST', '/custom/_search', {'query': {'ids': {'values': ['5']}}}, lambda r: [total(r), sources(r)])
# More new fields than the index has room for, so it is rebuilt with more. Everything must still be there.
case('doc: 300 new fields', 'POST', '/custom/_bulk?refresh=true', lines(*(x for i in range(100) for x in ({'index': {'_id': f'm{i}'}}, {f'word{i}': f'blue {i}', f'number{i}': i, f'part{i}': i / 4}))), bulk, NDJSON)
case('doc: ...earlier record is still there', 'GET', '/custom/_doc/1', None, lambda r: [r['_version'], r['_source']])
for f, v in (('word3', 'blue'), ('word99', '99'), ('word99.keyword', 'blue 99'), ('number77', 77), ('part50', 12.5), ('t', 'go')): finds(f'...{f} is searchable', {'match': {f: v}}, '/custom')
case('doc: over 1,000 fields', 'PUT', '/custom/_doc/big', {f'more{i}': i for i in range(900)})
case('index: strict mapping', 'PUT', '/strict', {'mappings': {'dynamic': 'strict', 'properties': {'a': {'type': 'keyword'}}}})
case('doc: strict mapping, unknown field', 'PUT', '/strict/_doc/1', {'b': 1})
case('index: dynamic false', 'PUT', '/loose', {'mappings': {'dynamic': False, 'properties': {'a': {'type': 'keyword'}}}})
case('doc: dynamic false, unknown field', 'PUT', '/loose/_doc/1?refresh=true', {'a': 'x', 'b': 1}, written)
finds('dynamic false, not searchable', {'term': {'b': 1}}, '/loose')
case('index: for empty text', 'PUT', '/blanks', {'mappings': {'properties': {'n': {'type': 'integer', 'fields': {'k': {'type': 'keyword'}}}, 'f': {'type': 'scaled_float', 'scaling_factor': 100, 'null_value': 7}, 'exact': {'type': 'long', 'coerce': False}, 'ok': {'type': 'boolean'}, 'day': {'type': 'date'}}}})
case('doc: empty text for a number', 'PUT', '/blanks/_doc/1?refresh=true', {'n': '', 'f': ['', 2], 'ok': ' '}, written); case('doc: empty text for an exact number', 'PUT', '/blanks/_doc/2', {'exact': ''}); case('doc: empty text for a date', 'PUT', '/blanks/_doc/2', {'day': ''})
case('doc: ...what they are', 'POST', '/blanks/_search', {'fields': ['*'], 'docvalue_fields': ['n', 'f', 'ok', 'n.k'], 'query': {'bool': {'must_not': {'exists': {'field': 'n'}}, 'filter': [{'term': {'f': 7}}, {'term': {'ok': False}}, {'term': {'n.k': ''}}]}}}, whole)
case('doc: a bulk that ends too early', 'POST', '/blanks/_bulk', lines({'index': {'_id': '3'}}, {'n': 1}, {'index': {'_id': '4'}}), bulk, NDJSON); case('doc: a bulk with nothing', 'POST', '/blanks/_bulk', lines({'index': {'_id': '4'}}), bulk, NDJSON)
case('index: synonyms', 'PUT', '/syn', {'settings': {'analysis': {'filter': {'syn': {'type': 'synonym', 'synonyms': ['tv, television']}}, 'analyzer': {'a': {'tokenizer': 'standard', 'filter': ['lowercase', 'syn']}}}}, 'mappings': {'properties': {'t': {'type': 'text', 'analyzer': 'a'}}}})
case('index: edge_ngram', 'PUT', '/ngram', {'settings': {'analysis': {'tokenizer': {'e': {'type': 'edge_ngram', 'min_gram': 2, 'max_gram': 8}}, 'analyzer': {'a': {'tokenizer': 'e'}}}}, 'mappings': {'properties': {'t': {'type': 'text', 'analyzer': 'a'}}}})
for t in ('search_as_you_type',): case(f'index: {t} field', 'PUT', f'/type-{t.replace("_", "-")}', {'mappings': {'properties': {'t': {'type': t}}}}, supported=False)

# ---- lists with an order, objects in lists --------------------------------------------------------------------------
# Cakes with layers from the bottom up. `type` and `option` line up, so a search can mix them.
C = '/cakes'
# Easy to miss: things that change the answer without being part of what is searched for.
query('named', {'term': {'brand': {'value': 'Alpha', '_name': 'a'}}})
query('named, further in', {'bool': {'must': [{'match_all': {}}], 'filter': [{'range': {'price': {'gte': 1, '_name': 'b'}}}]}})
agg('a kind it does not have, inside one that finds nothing', {'terms': {'field': 'brand'}, 'aggs': {'y': {'t_test': {'a': {'field': 'price'}, 'b': {'field': 'rating'}}}}}, {'match_none': {}}, supported=False)
case('doc: get, not in real time', 'GET', f'{P}/_doc/1?realtime=false', supported=False)
case('doc: mget with a routing', 'POST', f'{P}/_mget', {'docs': [{'_id': '1', 'routing': 'x'}]}, lambda r: [d['found'] for d in r['docs']])
case('doc: only to an alias', 'PUT', f'{P}/_doc/1?require_alias=true', {'title': 'x'}, supported=False)

def cakes(n=400):
    r, types, words = random.Random(7), ['cake', 'filling', 'frosting', 'crunch', 'glaze'], 'red velvet dark rich the of box lamp'.split()
    text = lambda: ' '.join(r.choices(words, k=r.randint(1, 4)))
    for i in range(n):
        layers = [(t, f'{t}:{r.choice("abc")}') for t in r.choices(types, k=r.randint(1, 7))]
        d = {'id': i, 'type': [x[0] for x in layers], 'option': [x[1] for x in layers], 'names': [text() for _ in range(r.randint(1, 3))], 'day': f'2026-0{r.randint(1, 3)}-{r.randint(10, 20)}{r.choice(["", "T10:00:00Z"])}'}
        # Some values have no words left in them, which counts in the scores of the others.
        if r.random() < 0.8: d['note'] = r.choice([text(), '', 'the', ['of', text()]])
        parts = [{k: v for k, v in {'key': r.choice(['flavor', 'color', 'sugar']), 'word': r.choice([None, 'plum', 'gold', ['plum', 'mint']]), 'n': r.choice([None, 1, 2.5, 7, 12]), 'day': r.choice([None, '2026-02-12', '2026-02-12T10:00:00Z'])}.items() if v is not None} for _ in range(r.randint(0, 3))]
        d['parts'] = parts[0] if len(parts) == 1 else parts
        yield d
list_of = {'type': 'text', 'analyzer': 'whole', 'position_increment_gap': 0}
case('index: cakes', 'PUT', C, {'settings': {'analysis': {'analyzer': {'whole': {'type': 'custom', 'tokenizer': 'keyword', 'filter': ['lowercase']}}}}, 'mappings': {'properties': {
    'id': {'type': 'integer'}, 'type': list_of, 'option': list_of, 'names': {'type': 'text'}, 'note': {'type': 'text', 'analyzer': 'english'}, 'day': {'type': 'date'},
    'parts': {'type': 'nested', 'properties': {'key': {'type': 'keyword'}, 'word': {'type': 'keyword'}, 'n': {'type': 'double'}, 'day': {'type': 'date'}}}}}})
case('index: change refresh_interval', 'PUT', f'{C}/_settings', {'index': {'refresh_interval': '-1'}})
case('doc: cakes', 'POST', f'{C}/_bulk?refresh=true', lines(*(x for d in cakes() for x in ({'index': {'_id': str(d['id'])}}, d))), bulk, NDJSON)
case('index: change number_of_shards', 'PUT', f'{C}/_settings', {'number_of_shards': 3})
case('index: GET cakes', 'GET', f'{C}/_mapping', None, lambda r: r['cakes']['mappings'])
def cake(name, q, **kw): case(f'cakes: {name}', 'POST', f'{C}/_search', {'query': q, 'size': 100}, ranked, **kw)
word = lambda w, **kw: {'match': {'query': w, **kw}}
order = lambda *rules, **kw: {'all_of': {'ordered': True, 'intervals': list(rules), **kw}}
def layers(name, rule, **kw): cake(f'intervals, {name}', {'intervals': {'type': rule}}, **kw)
layers('one', word('Crunch'))
layers('in order', order(word('cake'), word('filling'), word('glaze')))
layers('the same twice', order(word('cake'), word('cake')))
layers('directly on top', order(word('cake'), word('filling'), max_gaps=0))
layers('one between at most', order(word('cake'), word('filling'), max_gaps=1))
layers('any order', {'all_of': {'intervals': [word('cake'), word('glaze')]}})
layers('either', order({'any_of': {'intervals': [word('cake'), word('crunch')]}}, word('glaze')))
layers('mixed fields', order(word('cake'), word('filling:b', use_field='option'), {'any_of': {'intervals': [word('glaze:a', use_field='option'), word('glaze:c', use_field='option')]}}, max_gaps=-1))
layers('groups', order({'all_of': {'intervals': [word('cake'), word('glaze')]}}, word('crunch')))
layers('unknown word', order(word('cake'), word('nope')))
cake('intervals in text', {'intervals': {'names': word('velvet lamp', ordered=True, max_gaps=2)}})
cake('intervals in text, boosted', {'intervals': {'names': {**word('red the dark'), 'boost': 2}}})
cake('intervals, only stop words', {'intervals': {'note': {'any_of': {'intervals': [word('of'), word('lamp')]}}}})
cake('intervals on a keyword', {'intervals': {'parts': word('x')}})
cake('intervals, prefix', {'intervals': {'type': {'prefix': {'prefix': 'cr'}}}}, supported=False)
cake('intervals, same twice in any order', {'intervals': {'type': {'all_of': {'intervals': [word('cake'), word('cake')]}}}})
cake('phrase does not cross list values', {'match_phrase': {'names': {'query': 'velvet lamp', 'slop': 50}}})
cake('phrase, slop over the gap', {'match_phrase': {'names': {'query': 'velvet lamp', 'slop': 104}}})
cake('scores with empty values', {'match': {'note': 'velvet lamp'}})
part = lambda *q, **kw: {'nested': {'path': 'parts', 'query': {'bool': {'filter': list(q), **kw}}}}
key = lambda k: {'term': {'parts.key': k}}
def parts(name, *q, **kw): cake(f'nested, {name}', {'bool': {'filter': list(q)}}, **kw)
parts('one object has both', part(key('color'), {'term': {'parts.word': 'plum'}}))
parts('terms', part(key('flavor'), {'terms': {'parts.word': ['mint', 'gold']}}))
parts('range', part(key('sugar'), {'range': {'parts.n': {'gt': 1, 'lte': 7}}}))
parts('two objects', part(key('sugar')), part({'term': {'parts.n': 2.5}}))
parts('a day', part({'term': {'parts.day': '2026-02-12'}}))
parts('days', part(key('color'), {'terms': {'parts.day': ['2026-02-12', '2025']}}))
parts('should, must_not', part(should=[key('color'), {'exists': {'field': 'parts.n'}}], must_not=[{'match': {'parts.word': 'gold'}}]))
parts('two of three', part(should=[key('color'), {'exists': {'field': 'parts.n'}}, {'exists': {'field': 'parts.word'}}], minimum_should_match=2))
cake('nested, none like it', {'bool': {'must_not': [part(key('color'))]}})
cake('nested, score_mode none', {'nested': {'path': 'parts', 'query': key('color'), 'score_mode': 'none'}})
cake('nested field from outside', {'term': {'parts.key': 'color'}})
cake('nested, field from outside', {'bool': {'filter': [part({'range': {'id': {'gte': 0}}})]}})
cake('nested, unknown path', {'nested': {'path': 'nope', 'query': {'match_all': {}}}})
cake('nested, unknown path ignored', {'nested': {'path': 'nope', 'query': {'match_all': {}}, 'ignore_unmapped': True}})
cake('nested, scored', {'nested': {'path': 'parts', 'query': key('color')}})
cake('nested with intervals', {'bool': {'filter': [part(key('color')), {'intervals': {'type': order(word('cake'), word('glaze'))}}], 'must': [{'match': {'names': 'velvet'}}]}})
cake('terms on days', {'terms': {'day': ['2026-02-12', '2026-03']}})
cake('range, number and text', {'range': {'day': {'gte': 0, 'lt': '2026-02'}}})
cake('at least 0 of one', {'bool': {'should': [{'term': {'id': 5}}], 'minimum_should_match': 0}})
buckets = {t: {'intervals': {'type': order(word('cake'), word(t))}} for t in ('filling', 'glaze', 'crunch')}
for name, q in (('all', {'match_all': {}}), ('some', part(key('color'))['nested'])): case(f'cakes: buckets of layers, {name}', 'POST', f'{C}/_search', {'size': 0, 'query': q if 'match_all' in q else {'bool': {'filter': [{'nested': q}]}}, 'aggs': {'x': {'filters': {'filters': {**buckets, 'plum': part({'term': {'parts.word': 'plum'}})}}, 'aggs': {'last': {'max': {'field': 'id'}}}}, 'y': {'filters': {'filters': buckets}}}}, aggs)
case('cakes: sort on a nested field', 'POST', f'{C}/_search', {'sort': ['parts.n']}, supported=False)
def objects(name, inner, q=None): case(f'cakes: nested aggregation, {name}', 'POST', f'{C}/_search', {'size': 0, 'query': q or {'match_all': {}}, 'aggs': {'x': {'nested': {'path': 'parts'}, 'aggs': inner}}}, aggs)
objects('none inside', {}); objects('terms and back', {'k': {'terms': {'field': 'parts.key'}, 'aggs': {'n': {'stats': {'field': 'parts.n'}}, 'b': {'reverse_nested': {}, 'aggs': {'i': {'max': {'field': 'id'}}}}}}}); objects('a filter', {'f': {'filter': {'term': {'parts.key': 'color'}}, 'aggs': {'w': {'terms': {'field': 'parts.word'}}, 'd': {'date_histogram': {'field': 'parts.day', 'calendar_interval': 'month'}}}}}, {'range': {'id': {'lt': 200}}})
objects('hits', {'t': {'top_hits': {'size': 3, 'sort': [{'parts.n': {'order': 'desc', 'missing': '_last'}}]}}}, {'range': {'id': {'lt': 30}}}); objects('composite', {'c': {'composite': {'sources': [{'k': {'terms': {'field': 'parts.key'}}}, {'w': {'terms': {'field': 'parts.word', 'missing_bucket': True}}}], 'size': 6}}}); objects('a field of the record', {'i': {'max': {'field': 'id'}}}); objects('significant_terms', {'s': {'significant_terms': {'field': 'parts.word', 'min_doc_count': 1}}}, {'range': {'id': {'lt': 40}}})
case('cakes: nested aggregation, unknown path', 'POST', f'{C}/_search', {'size': 0, 'aggs': {'x': {'nested': {'path': 'nope'}, 'aggs': {'m': {'max': {'field': 'nope.a'}}}}}}, aggs); case('cakes: reverse_nested outside of one', 'POST', f'{C}/_search', {'size': 0, 'aggs': {'x': {'reverse_nested': {}}}})

# ---- nested scores and inner_hits ------------------------------------------------------------------------------------
def inside(name, q, more={}, **kw): case(f'cakes: {name}', 'POST', f'{C}/_search', {'query': q, 'size': 40, '_source': ['id'], **more}, whole, **kw)
for mode in ('avg', 'sum', 'max', 'min'): cake(f'nested, score_mode {mode}', {'nested': {'path': 'parts', 'query': {'bool': {'should': [key('color'), {'match': {'parts.word': 'plum'}}, {'range': {'parts.n': {'gt': 2, 'boost': 3}}}]}}, 'score_mode': mode, 'boost': 1.5}})
found = {'nested': {'path': 'parts', 'query': {'bool': {'must': [key('color')], 'should': [{'term': {'parts.word': 'plum'}}]}}}}
def showing(q=found, **o): return {'nested': {**q['nested'], 'inner_hits': o}}
inside('inner_hits', showing())
inside('inner_hits, options', showing(name='it', size=1, _source=['parts.word'], sort=[{'parts.n': 'desc'}], fields=['parts.key'], docvalue_fields=['parts.day']), {'sort': ['id']})
inside('inner_hits, from', showing(**{'from': 1}))
inside('inner_hits, the number of the write', showing(version=True, size=1, docvalue_fields=['_seq_no']), {'docvalue_fields': ['_seq_no'], 'sort': ['id'], 'size': 20})
inside('inner_hits, named queries', {'bool': {'must': [showing(name='z')], 'filter': [{'range': {'id': {'gte': 9, '_name': 'late'}}}], 'should': [{'nested': {'path': 'parts', 'query': {'term': {'parts.key': {'value': 'sugar', '_name': 'sweet'}}}, 'inner_hits': {}}}]}})
inside('inner_hits, twice the same name', {'bool': {'must': [showing(), showing()]}})
inside('inner_hits, too many', showing(size=101))
inside('inner_hits, highlight', showing(highlight={'fields': {'parts.key': {}}}))
inside('nested in function_score', {'function_score': {'query': found, 'functions': [{'filter': key('flavor'), 'weight': 5}, {'filter': part(key('flavor')), 'weight': 2}]}})

# ---- more field types, and ways to ask for values ---------------------------------------------------------------------
G = '/gear'
case('index: gear', 'PUT', G, {'settings': {'analysis': {'normalizer': {'folded': {'type': 'custom', 'filter': ['lowercase', 'asciifolding']}}, 'analyzer': {'plain': {'type': 'simple'}, 'few': {'type': 'stop'}}}}, 'mappings': {
    'dynamic_templates': [{'ids': {'match': '*_id', 'mapping': {'type': 'keyword'}}}, {'words': {'match_mapping_type': 'string', 'unmatch': 'x*', 'mapping': {'type': 'text', 'copy_to': 'all'}}}],
    'properties': {'n': {'type': 'integer'}, 'name': {'type': 'text', 'copy_to': 'all'}, 'all': {'type': 'text'}, 'cost': {'type': 'scaled_float', 'scaling_factor': 100}, 'half': {'type': 'half_float'}, 'big': {'type': 'unsigned_long'},
        'at': {'type': 'date_nanos'}, 'path': {'type': 'wildcard'}, 'spec': {'type': 'flattened'}, 'title': {'type': 'alias', 'path': 'name'}, 'raw': {'type': 'binary'}, 'maker': {'type': 'keyword', 'normalizer': 'folded'},
        'state': {'type': 'keyword', 'null_value': 'unknown'}, 'loose': {'type': 'integer', 'ignore_malformed': True}, 'plain': {'type': 'text', 'analyzer': 'plain'}, 'few': {'type': 'text', 'analyzer': 'few'},
        'typed': {'type': 'completion'}, 'typed_exactly': {'type': 'completion', 'analyzer': 'keyword', 'preserve_separators': False}}}})
def gear(n=120):
    r = random.Random(5); w = 'red fox lamp desk oak foxes box quick brown telescope'.split()
    for i in range(n):
        d = {'n': i, 'name': ' '.join(r.choices(w, k=r.randint(1, 6))), 'cost': round(r.uniform(0, 90), 3), 'half': r.choice([0.1, 1.5, 2.7]), 'big': 2**63 + r.randint(0, 9) * 5000, 'at': f'2026-01-{r.randint(10, 28)}T10:00:00.{r.randint(0, 999999999):09}Z',
             'path': '/'.join(r.choices(w, k=3)) + r.choice(['.PDF', '.txt', '\nend']), 'spec': {'size': r.choice(['s', 'm', 'l']), 'in': {'k': r.randint(1, 3)}}, 'raw': 'c3BlaXI=', 'maker': r.choice(['Ågot', 'agot', 'Bo']), 'state': r.choice([None, 'new', 'old']),
             'loose': r.choice([1, '2', 'three', 4]), 'plain': "Bo's 3 " + r.choice(w), 'few': 'the ' + r.choice(w), 'dots.in.name': r.randint(0, 5), 'shop_id': f'S{i % 7}', 'extra': r.choice(w), 'xtra': r.choice(w)}
        d['typed'] = {'input': [d['name'], f'{r.choice(w)} {i}'], 'weight': i * 37 % 121}; d['typed_exactly'] = {'input': f'{r.choice(w)} {i}', 'weight': i * 53 % 121}
        yield d
case('doc: gear', 'POST', f'{G}/_bulk?refresh=true', lines(*(x for d in gear() for x in ({'index': {'_id': str(d['n'])}}, d))), bulk, NDJSON)
case('index: GET gear', 'GET', f'{G}/_mapping', None, lambda r: r['gear']['mappings'])
def wear(name, body, get=whole, **kw): case(f'gear: {name}', 'POST', f'{G}/_search', {'size': 30, '_source': False, **body}, get, **kw)
def tool(name, q, **kw): wear(name, {'query': q}, **kw)
tool('scaled_float', {'range': {'cost': {'gte': 10.004, 'lt': 60.996}}})
tool('half_float', {'term': {'half': 0.1}})
tool('unsigned_long', {'range': {'big': {'gt': 9223372036854785808}}})
tool('date_nanos', {'range': {'at': {'gte': '2026-01-15T10:00:00.500000001Z'}}})
tool('wildcard field', {'wildcard': {'path': {'value': '*fox*.pdf', 'case_insensitive': True}}})
tool('wildcard field, over a line break', {'wildcard': {'path': '*lamp*end'}})
tool('flattened', {'term': {'spec.size': 'm'}})
tool('flattened, anywhere', {'term': {'spec': '2'}})
tool('alias', {'match': {'title': 'fox lamp'}})
tool('copy_to', {'match': {'all': {'query': 'telescope oak', 'operator': 'and'}}})
tool('normalizer', {'terms': {'maker': ['AGOT']}})
tool('null_value', {'term': {'state': 'unknown'}})
tool('ignore_malformed', {'exists': {'field': 'loose'}})
tool('_ignored', {'term': {'_ignored': 'loose'}})
tool('dynamic template', {'term': {'shop_id': 'S3'}})
tool('dots in names', {'term': {'dots.in.name': 3}})
tool('simple analyzer', {'match': {'plain': 's'}})
tool('stop analyzer', {'match': {'few': 'the fox'}})
# Not [all]: Elasticsearch shows what's copied to a field in an order that changes when it restarts.
everything = [f'{c}*' for c in 'bcdefhlmnpqrstx'] + [{'field': 'at', 'format': 'yyyy-MM-dd'}]
wear('fields', {'fields': everything, 'sort': ['n']})
wear('docvalue_fields', {'docvalue_fields': ['cost', 'half', 'big', 'at', 'maker', 'state', 'spec', 'spec.size', {'field': 'at', 'format': 'epoch_millis'}], 'sort': ['n']})
wear('stored_fields', {'stored_fields': ['_source'], 'sort': ['n'], 'size': 2})
wear('sort, missing values', {'sort': [{'loose': 'desc'}, {'half': 'asc'}, 'n']})
wear('sort, date_nanos', {'sort': [{'at': 'desc'}]})
wear('sort, unmapped_type', {'sort': [{'nope': {'order': 'desc', 'unmapped_type': 'long'}}, 'n'], 'size': 3})
wear('track_scores', {'query': {'match': {'name': 'fox'}}, 'sort': ['n'], 'track_scores': True})
wear('version, seq_no', {'version': True, 'seq_no_primary_term': True, 'sort': ['n'], 'size': 3})
wear('aggregations on them', {'size': 0, 'aggs': {'a': {'terms': {'field': 'maker'}}, 'b': {'avg': {'field': 'cost'}}, 'c': {'terms': {'field': 'spec.size'}}, 'd': {'terms': {'field': 'state'}}, 'e': {'max': {'field': 'half'}}, 'f': {'histogram': {'field': 'cost', 'interval': 20}}}})
case('index: a default analyzer', 'PUT', '/usual', {'settings': {'analysis': {'analyzer': {'default': {'type': 'english'}}}}, 'mappings': {'properties': {'a': {'type': 'text'}, 'b': {'type': 'text', 'analyzer': 'standard', 'search_quote_analyzer': 'standard'}}}})
case('doc: a default analyzer', 'PUT', '/usual/_doc/1?refresh=true', {'a': 'running foxes', 'b': 'running foxes', 'c': 'running foxes'}, written)
for f in 'abc': case(f'doc: a default analyzer, {f}', 'POST', '/usual/_search', {'query': {'match': {f: 'run'}}}, ranked)
case('api: _analyze, a default analyzer', 'POST', '/usual/_analyze', {'text': 'Running foxes'}, lambda r: [t['token'] for t in r['tokens']])
case('index: default_search', 'PUT', '/usual_search', {'settings': {'analysis': {'analyzer': {'default_search': {'type': 'english'}}}}})
case('doc: default_search', 'PUT', '/usual_search/_doc/1?refresh=true', {'a': 'run foxes'}, written)
for q in ('running', 'foxes'): case(f'doc: default_search, {q}', 'POST', '/usual_search/_search', {'query': {'match': {'a': q}}}, ranked)
case('index: search_quote_analyzer', 'PUT', '/quote', {'mappings': {'properties': {'a': {'type': 'text', 'analyzer': 'english', 'search_quote_analyzer': 'standard'}}}}, supported=False)
case('gear: _field_caps', 'GET', f'{G}/_field_caps?fields=*', None, lambda r: {k: {t: [v['searchable'], v['aggregatable']] for t, v in x.items()} for k, x in r['fields'].items() if k[0] != '_'})
case('gear: _explain', 'POST', f'{G}/_explain/3', {'query': {'match': {'all': 'fox oak'}}}, lambda r: [r['matched'], (r.get('explanation') or {}).get('value')])
case('gear: _validate', 'POST', f'{G}/_validate/query', {'query': {'term': {'n': 'x'}}}, lambda r: r['valid'])
case('gear: filter_path', 'POST', f'{G}/_search?filter_path=hits.total,hits.hits._id&rest_total_hits_as_int=true', {'sort': ['n'], 'size': 3})
CASES[-1] = CASES[-1][:4] + (whole,) + CASES[-1][5:]
case('gear: ?q=', 'GET', f'{G}/_search?q=name:fox%20AND%20n:%3E50&sort=n&_source=false', None, whole)
case('gear: if_seq_no', 'PUT', f'{G}/_doc/1?if_seq_no=99999&if_primary_term=1', {'n': 1})

# ---- query strings, function_score, highlight and the rest --------------------------------------------------------------
def words(name, q, **kw): query(f'query_string, {name}', {'query_string': {'query': q, **kw}})
words('every field', 'telescope Kitchen')
words('operators', '+telescope -wireless (keyboard OR bluetooth)^2', default_field='description')
words('phrases, patterns, typos', '"wireless the"~3 tele* key?oard telescpe~ /run+er/', fields=['title^2', 'description'])
words('ranges and exists', 'price:[10 TO 60} AND stock:>100 AND _exists_:brand')
words('default_operator', 'telescope wireless', default_operator='and', fields=['title', 'description'])
words('broken', 'title:(telescope')
words('broken, lenient', 'price:cheap telescope', lenient=True)
def plain(name, q, **kw): query(f'simple_query_string, {name}', {'simple_query_string': {'query': q, 'fields': ['title^2', 'description'], **kw}})
plain('operators', 'telescope | "wireless the"~2 -keyboard blue*')
plain('default_operator', 'telescope wireless keybord~1', default_operator='and')
plain('broken', '((telescope + "wireless')
plain('flags', 'tele* | keyboard', flags='PREFIX')
query('multi_match without fields', {'multi_match': {'query': 'telescope'}})
query('range on words', {'range': {'title': {'gte': 'telescope', 'lt': 'the'}}})
fn = lambda *f, **kw: {'function_score': {'query': mm, 'functions': list(f), **kw}}
toys, near = {'filter': {'term': {'category': 'Toys'}}, 'weight': 3}, {'gauss': {'created_at': {'origin': '2024-06-01', 'scale': '200d', 'offset': '5d'}}}
liked = {'field_value_factor': {'field': 'price', 'missing': 2, 'modifier': 'log1p', 'factor': 1.5}, 'weight': 0.5}
for mode in ('multiply', 'sum', 'avg', 'first', 'max', 'min'): query(f'function_score, {mode}', fn(toys, near, liked, score_mode=mode))
for mode in ('replace', 'sum', 'avg', 'max', 'min'): query(f'function_score, boost_mode {mode}', fn(toys, liked, boost_mode=mode, max_boost=4))
query('function_score, linear and exp', fn({'linear': {'price': {'origin': 30, 'scale': 20}}}, {'exp': {'stock': {'origin': 200, 'scale': 50, 'decay': 0.3}}, 'filter': {'term': {'in_stock': True}}}, min_score=0.5))
query('function_score, not a number', {'function_score': {'field_value_factor': {'field': 'stock', 'modifier': 'ln1p'}}})
for mode in ('max', 'min'): query(f'function_score, not a number, {mode}', fn({'field_value_factor': {'field': 'stock', 'modifier': 'ln1p'}}, toys, score_mode=mode, boost_mode=mode))
query('function_score, random', {'function_score': {'random_score': {'seed': 7, 'field': 'stock'}}})
query('function_score, inside a filter', {'bool': {'filter': fn(toys, min_score=8), 'must': {'match': {'description': 'the'}}}})
def marks(name, q, **o): search(f'highlight: {name}', {'query': q, 'size': 12, '_source': False, 'highlight': o}, whole)
text = {'bool': {'must': [{'match': {'description': 'telescope the'}}], 'should': [{'match_phrase': {'description': {'query': 'wireless keyboard', 'slop': 4}}}, {'prefix': {'title': 'run'}}]}}
marks('fields', text, fields={'title': {}, 'desc*': {}})
marks('fragments', text, order='score', fields={'description': {'fragment_size': 40, 'number_of_fragments': 3}})
marks('the whole text', text, number_of_fragments=0, pre_tags=['<b>'], post_tags=['</b>'], fields={'description': {}})
marks('no match', text, fields=[{'note': {'no_match_size': 20}}, {'title': {'no_match_size': 30}}])
marks('any field', text, require_field_match=False, encoder='html', fields={'title': {}, 'title.en': {}})
marks('another query', text, highlight_query={'fuzzy': {'title': 'telescpe'}}, fields={'title': {}})
marks('stemmed', {'match': {'title.en': 'run study'}}, fields={'title.en': {}})
marks('word boundaries', text, boundary_scanner='word', fields={'description': {'fragment_size': 30}})
marks('another highlighter', text, type='fvh', fields={'title': {}})
search('collapse: inner_hits', {'query': mm, '_source': False, 'collapse': {'field': 'category', 'inner_hits': {'name': 'cheap', 'size': 2, 'sort': [{'price': 'asc'}, 'id'], '_source': ['price']}}}, whole)
search('collapse: sort', {'query': mm, '_source': False, 'collapse': {'field': 'brand'}, 'sort': [{'price': 'desc'}, 'id'], 'aggs': {'n': {'cardinality': {'field': 'brand'}}}}, whole)
search('collapse: a number', {'query': mm, '_source': False, 'collapse': {'field': 'rating'}, 'from': 3, 'size': 7}, whole)
search('collapse: text', {'query': mm, 'collapse': {'field': 'title'}}, ok)
again = {'rescore_query': {'match_phrase': {'description': {'query': 'telescope the', 'slop': 20}}}, 'query_weight': 0.7, 'rescore_query_weight': 2}
search('rescore', {'query': mm, 'rescore': {'window_size': 50, 'query': again}}, ranked)
search('rescore: twice', {'query': mm, 'rescore': [{'window_size': 50, 'query': again}, {'window_size': 10, 'query': {**again, 'score_mode': 'max'}}]}, ranked)
search('rescore: with a sort', {'query': mm, 'sort': ['id'], 'rescore': {'query': again}}, ok)
search('named: scores', {'query': {'bool': {'should': [{'match': {'title': {'query': 'telescope', '_name': 'title'}}}, {'match': {'description': {'query': 'telescope', '_name': 'text'}}}]}}, '_source': False}, whole)
case('named: include_named_queries_score', 'POST', f'{P}/_search?include_named_queries_score=true', {'query': {'bool': {'should': [{'match': {'title': {'query': 'telescope', '_name': 'title'}}}, {'match': {'description': {'query': 'telescope', '_name': 'text', 'boost': 2}}}]}}, '_source': False}, whole)
def hint(name, s, ix=P): case(f'suggest: {name}', 'POST', f'{ix}/_search', {'size': 0, 'suggest': s}, lambda r: whole(r['suggest']))
hint('words', {'text': 'telescpe wirless keyboard', 'a': {'term': {'field': 'title'}}, 'b': {'term': {'field': 'description', 'suggest_mode': 'always', 'size': 2, 'sort': 'frequency'}}})
hint('one typo', {'a': {'text': 'acordion bluetoth', 'term': {'field': 'title', 'max_edits': 1, 'prefix_length': 2}}})
hint('completion', {'a': {'prefix': 'fo', 'completion': {'field': 'typed', 'size': 50}}, 'b': {'prefix': 'red f', 'completion': {'field': 'typed_exactly', 'size': 3}}}, G)
hint('completion, a typo', {'a': {'prefix': 'telxsc', 'completion': {'field': 'typed_exactly', 'fuzzy': {'fuzziness': 'AUTO'}, 'size': 8}}}, G)
hint('completion, a pattern', {'a': {'regex': '(fox|box).[1-3]', 'completion': {'field': 'typed_exactly', 'size': 20}}}, G)
hint('completion, no duplicates', {'a': {'prefix': 'lamp', 'completion': {'field': 'typed', 'skip_duplicates': True, 'size': 9}}}, G)
like = lambda **kw: {'more_like_this': {'min_term_freq': 1, 'min_doc_freq': 2, **kw}}
query('more_like_this, text', like(fields=['title', 'description'], like='A telescope and a wireless keyboard'))
query('more_like_this, a record', like(fields=['title'], like={'_id': '12'}, minimum_should_match='20%'))
query('more_like_this, included', like(fields=['description'], like=[{'_id': '12'}, {'_id': '40'}], include=True, max_query_terms=8, unlike='the telescope', boost_terms=1.2))
query('more_like_this, a new record', like(fields=['title', 'brand'], like={'doc': {'title': 'telescope runner', 'brand': 'Alpha'}}))
at = lambda w: {'span_term': {'description': w}}
query('span_near', {'span_near': {'clauses': [at('telescope'), at('the')], 'slop': 6, 'in_order': True}})
query('span_near, any order', {'span_near': {'clauses': [at('telescope'), at('the'), at('and')], 'slop': 12, 'in_order': False}})
query('span_or, span_first', {'span_first': {'match': {'span_or': {'clauses': [at('telescope'), at('running')]}}, 'end': 5}})
query('span_not', {'span_not': {'include': at('telescope'), 'exclude': at('the'), 'pre': 2, 'post': 2}})
query('span_containing', {'span_containing': {'little': at('keyboard'), 'big': {'span_near': {'clauses': [at('the'), at('and')], 'slop': 15}}}})
query('span_multi', {'span_near': {'clauses': [{'span_multi': {'match': {'prefix': {'description': 'tele'}}}}, at('the')], 'slop': 9}})
query('span_field_masking', {'span_near': {'clauses': [{'span_term': {'title': 'telescope'}}, {'span_field_masking': {'query': {'span_term': {'title.en': 'run'}}, 'field': 'title'}}], 'slop': 5, 'in_order': False}})

# ---- answers that v0.1.0 had wrong --------------------------------------------------------------------------------------
query('match, one word and minimum_should_match', {'match': {'title': {'query': 'telescope', 'minimum_should_match': 2}}})
query('match_bool_prefix, a space at the end', {'match_bool_prefix': {'title': 'wireless tele '}})
query('match_bool_prefix, a keyword', {'match_bool_prefix': {'category': 'Kit'}})
query('fuzzy, a very short word', {'match': {'title': {'query': 'te', 'fuzziness': 1}}})
query('bool, must_not and minimum_should_match', {'bool': {'must_not': [{'term': {'category': 'Toys'}}], 'minimum_should_match': 1}})
search('max_score, sorted by a field', {'query': mm, 'sort': SORT, 'size': 2, '_source': False}, whole)
search('max_score, sorted by score and a field', {'query': mm, 'sort': ['_score', 'id'], 'size': 2, '_source': False}, whole)
search('max_score, no hits asked for', {'query': mm, 'size': 0}, whole)
query('regexp, anchors are letters', {'regexp': {'title.raw': '^Tele.*'}})
query('regexp, anything', {'regexp': {'title.raw': 'Tele@'}})
query('regexp, quoted', {'regexp': {'title': '"tele".*'}})
query('regexp, repeats and classes', {'regexp': {'title': '[k-t][a-z]{4,6}|(run)+.+'}})
query('regexp, complement', {'regexp': {'title': 'tele~(x)'}}, supported=False)

# The ten searches in examples/, as if today were 22 December 2026.
E = f'/{examples.INDEX}'
case('index: examples', 'PUT', E, examples.MAPPING)
case('doc: examples', 'POST', f'{E}/_bulk?refresh=true', lines(*examples.records(dt.datetime(2026, 12, 22, 12, tzinfo=dt.timezone.utc))), bulk, NDJSON)
for name in examples.SEARCHES:
    body = json.loads((ROOT / f'examples/{name}.json').read_text().replace('"now-', '"2026-12-22T12:00:00Z||-'))
    case(f'example: {name}', 'POST', f'{E}/_search', body, lambda r: [total(r), [[h['_id'], h['_score'], h.get('sort')] for h in r['hits']['hits']], r.get('aggregations')])

# ---- analyzers, synonyms and languages ------------------------------------------------------------------------------
W = '/words'
def analyzed(r): return [[t[k] for k in ('token', 'position', 'start_offset', 'end_offset', 'type')] + [t.get('positionLength', 1)] for t in r['tokens']]
def reloaded(r):
    """Without the names of servers and the number of copies."""
    d = r.get('reload_analyzers_details', r)
    return [r.get('result'), d['_shards']['failed'], [[i['index'], sorted(i['reloaded_analyzers'])] for i in d['reload_details']]]
def split(name, text, **how): case(f'analyze: {name}', 'POST', '/_analyze', {'text': text, **how}, analyzed)

TEXTS = {'arabic': 'وكتب الطلاب كتاباتهم في المدارس', 'armenian': 'գրքերը սեղանների վրա են', 'basque': 'liburuak etxeetan daude', 'bengali': 'ছেলেরা বইগুলো পড়ছে', 'brazilian': 'As crianças estavam correndo rapidamente', 'bulgarian': 'Децата играеха в градините',
         'catalan': "L'home caminava pels carrers", 'cjk': '東京都のカタカナ and ﾊﾝｶｸ 한국어 text', 'czech': 'Děti si hrály v zahradách', 'danish': 'Børnene legede i haverne', 'dutch': 'De kinderen speelden in de tuinen', 'estonian': 'Lapsed mängisid aedades', 'finnish': 'Lapset leikkivät puutarhoissa',
         'french': "L'été, les enfants jouaient à l'école des garçons", 'galician': 'Os nenos xogaban nos xardíns', 'german': 'Die Kinder spielten in den großen Gärten', 'greek': 'Τα παιδιά έπαιζαν στους κήπους', 'hindi': 'बच्चे किताबें पढ़ रहे थे', 'hungarian': 'A gyerekek a kertekben játszottak',
         'indonesian': 'Anak-anak bermain di taman-taman kebahagiaan', 'irish': "Bhí na páistí ag súgradh sna gairdíní, d'fhear", 'italian': "I bambini giocavano nei giardini dell'università", 'latvian': 'Bērni spēlējās dārzos', 'lithuanian': 'Vaikai žaidė soduose', 'norwegian': 'Barna lekte i hagene',
         'persian': 'بچه‌ها در باغ‌ها بازی می‌کردند', 'portuguese': 'As crianças brincavam nos jardins', 'romanian': 'Copiii se jucau în grădinile școlilor', 'russian': 'Дети играли в красивых садах', 'sorani': 'منداڵەکان لە باخچەکان یارییان دەکرد', 'spanish': 'Los niños jugaban en los jardines',
         'swedish': 'Barnen lekte i trädgårdarna', 'turkish': "Çocuklar İstanbul'un bahçelerinde oynuyorlardı", 'serbian': 'Деца су се играла у баштама', 'fingerprint': 'Zoë yes yes, Écho alpha', 'pattern': 'one,two  Three-four', 'simple': "The 2 QUICK Brown-Foxes dog's", 'stop': 'The quick and the dead', 'keyword': 'New York', 'snowball': 'The running foxes'}
for name, text in TEXTS.items(): split(name, text, analyzer=name)
for name, text, t in [('ngram', 'Quick Fox', {'type': 'ngram', 'min_gram': 2, 'max_gram': 3}), ('edge_ngram', '2 Quick Foxes.', {'type': 'edge_ngram', 'min_gram': 1, 'max_gram': 4, 'token_chars': ['letter']}), ('path_hierarchy', '/one/two/three', 'path_hierarchy'), ('path_hierarchy, reversed', 'a.b.example.com', {'type': 'path_hierarchy', 'delimiter': '.', 'reverse': True, 'skip': 1}),
                      ('pattern', 'a, b;c', {'type': 'pattern', 'pattern': '[,;]\\s*'}), ('pattern, a group', '"a","b c"', {'type': 'pattern', 'pattern': '"([^"]+)"', 'group': 1}), ('simple_pattern', 'fd-786-335-514-x', {'type': 'simple_pattern', 'pattern': '[0-9]{3}'}), ('simple_pattern_split', 'an_underscored_phrase', {'type': 'simple_pattern_split', 'pattern': '_'}),
                      ('char_group', 'The QUICK-brown fox, 2', {'type': 'char_group', 'tokenize_on_chars': ['whitespace', '-', 'punctuation']}), ('letter', "You're the 1st, dog's", 'letter'), ('lowercase', "You're the 1st", 'lowercase')]:
    split(f'tokenizer {name}', text, tokenizer=t)
for name, text, f in [('html_strip', '<p>I&apos;m so <b class="x">happy</b>!</p><script>no()</script> a&amp;b &#233;', ['html_strip']), ('mapping', 'My license plate is ٢٥٠١٥ :)', [{'type': 'mapping', 'mappings': ['٠ => 0', '١ => 1', '٢ => 2', '٥ => 5', ':) => _happy_']}]), ('pattern_replace', 'My card is 123-456-789', [{'type': 'pattern_replace', 'pattern': '(\\d+)-(?=\\d)', 'replacement': '$1_'}])]:
    split(f'char filter {name}', text, tokenizer='standard', char_filter=f)
for name, text, f in [('synonym_graph', 'cheap ny tv sets', [{'type': 'synonym_graph', 'synonyms': ['ny, new york city', 'tv => television, telly set']}]), ('synonym', 'cheap ny tv sets', [{'type': 'synonym', 'synonyms': ['ny, new york city', 'tv => television, telly set']}]), ('word_delimiter_graph', 'PowerShot500 wi-fi O\'Neil\'s', [{'type': 'word_delimiter_graph', 'catenate_all': True, 'preserve_original': True}]),
                      ('shingle', 'the quick brown fox', [{'type': 'shingle', 'min_shingle_size': 2, 'max_shingle_size': 3}]), ('ngram', 'quick', [{'type': 'ngram', 'min_gram': 2, 'max_gram': 3}]), ('edge_ngram', 'quick fox', [{'type': 'edge_ngram', 'min_gram': 1, 'max_gram': 3, 'preserve_original': True}]), ('stemmer, light_german', 'Die Gärten der Häuser', ['lowercase', {'type': 'stemmer', 'language': 'light_german'}]),
                      ('snowball', 'chevaux nationaux', [{'type': 'snowball', 'language': 'French'}]), ('elision', "l'avion j'ai d'or", [{'type': 'elision', 'articles_case': True, 'articles': ['l', 'j']}]), ('keyword_marker, stemmer_override', 'jumping running skies', [{'type': 'keyword_marker', 'keywords': ['jumping']}, {'type': 'stemmer_override', 'rules': ['skies => sky']}, 'porter_stem']),
                      ('multiplexer', 'Going HOME', [{'type': 'multiplexer', 'filters': ['lowercase', 'lowercase, porter_stem']}]), ('common_grams', 'the quick fox is brown', [{'type': 'common_grams', 'common_words': ['the', 'is']}]), ('cjk_width, cjk_bigram', '東京 ｶﾀｶﾅ ＡＢＣ', ['cjk_width', 'cjk_bigram']), ('pattern_capture', 'john@example.com', [{'type': 'pattern_capture', 'patterns': ['(\\w+)@', '@(.+)']}]),
                      ('length, truncate, reverse, unique', 'a bb ccccc bb', [{'type': 'length', 'min': 2}, {'type': 'truncate', 'length': 3}, 'reverse', 'unique']), ('limit', 'one two three', [{'type': 'limit', 'max_token_count': 2}]), ('keep, keep_types', 'one 2 three', [{'type': 'keep_types', 'types': ['<NUM>'], 'mode': 'exclude'}, {'type': 'keep', 'keep_words': ['one']}]), ('fingerprint', 'zebra apple zebra', ['fingerprint']),
                      ('apostrophe, trim, uppercase', "Istanbul'a veya", ['apostrophe', 'trim', 'uppercase']), ('scandinavian_folding, asciifolding', 'blåbærsyltetøj Ünïcödé', ['scandinavian_folding', {'type': 'asciifolding', 'preserve_original': True}]), ('decimal_digit', '१२३ ٤', ['decimal_digit']), ('remove_duplicates, keyword_repeat', 'foxes run', ['keyword_repeat', 'porter_stem', 'remove_duplicates'])]:
    split(f'filter {name}', text, tokenizer='standard', filter=f)

case('synonym set: PUT', 'PUT', '/_synonyms/things', {'synonyms_set': [{'id': 'tv', 'synonyms': 'tv => television, telly set'}, {'id': 'ny', 'synonyms': 'ny, new york, big apple'}, {'id': 'nb', 'synonyms': 'laptop, notebook'}]}, reloaded)
case('index: synonyms and n-grams', 'PUT', W, {
    'settings': {'analysis': {
        'filter': {'set': {'type': 'synonym_graph', 'synonyms_set': 'things', 'updateable': True}, 'pairs': {'type': 'synonym', 'synonyms': ['laptop, notebook', 'fox, foxes', 'run => running, jog']}, 'starts': {'type': 'edge_ngram', 'min_gram': 2, 'max_gram': 6}, 'parts': {'type': 'word_delimiter_graph', 'preserve_original': True, 'catenate_all': True}},
        'analyzer': {'asked': {'tokenizer': 'standard', 'filter': ['lowercase', 'set']}, 'kept': {'tokenizer': 'standard', 'filter': ['lowercase', 'pairs']}, 'starts': {'tokenizer': 'standard', 'filter': ['lowercase', 'starts']}, 'parts': {'tokenizer': 'whitespace', 'filter': ['parts', 'lowercase']}, 'page': {'tokenizer': 'standard', 'char_filter': ['html_strip'], 'filter': ['lowercase']}}}},
    'mappings': {'properties': {'n': {'type': 'integer'}, 'a': {'type': 'text', 'search_analyzer': 'asked'}, 'b': {'type': 'text', 'analyzer': 'kept'}, 'c': {'type': 'text', 'analyzer': 'starts', 'search_analyzer': 'standard'}, 'd': {'type': 'text', 'analyzer': 'parts'}, 'e': {'type': 'text', 'analyzer': 'page'}, 'f': {'type': 'text', 'analyzer': 'french'}}}})
def notes(n=240):
    r = random.Random(7)
    v = 'ny new york big apple laptop notebook tv television telly set the red fox foxes run running cheap WiFi6 power-shot PowerShot500 café chevaux cheval nationaux'.split()
    for i in range(n): t = ' '.join(r.choices(v, k=r.randint(1, 12))); yield {'n': i, **{k: t for k in 'abcdf'}, 'e': f'<p class="x">{t.replace(" ", "</p> <b>", 1)}</b>'}
case('doc: synonyms and n-grams', 'POST', f'{W}/_bulk?refresh=true', lines(*(x for d in notes() for x in ({'index': {'_id': str(d['n'])}}, d))), bulk, NDJSON)
def word(name, q, show=None, **kw): case(f'words: {name}', 'POST', f'{W}/_search', {'query': q, 'size': 15, 'sort': ['_score', 'n'], '_source': False, **({'highlight': {'fields': show}} if show else {})}, whole, **kw)
ASKED = [('match', {'match': {'a': 'cheap ny laptop'}}), ('match, and', {'match': {'a': {'query': 'ny tv', 'operator': 'and'}}}), ('match, no phrases', {'match': {'a': {'query': 'ny laptop', 'auto_generate_synonyms_phrase_query': False}}}), ('match, minimum_should_match', {'match': {'a': {'query': 'cheap ny fox', 'minimum_should_match': 2}}}),
         ('match_phrase', {'match_phrase': {'a': 'red laptop'}}), ('match_phrase, several words', {'match_phrase': {'a': 'cheap ny'}}), ('match_phrase, slop', {'match_phrase': {'a': {'query': 'laptop fox', 'slop': 3}}}), ('match_phrase_prefix', {'match_phrase_prefix': {'a': 'laptop ru'}}), ('match_bool_prefix', {'match_bool_prefix': {'a': 'laptop ru'}}),
         ('query_string', {'query_string': {'query': 'a:(laptop -fox) OR a:"red notebook"'}}), ('multi_match', {'multi_match': {'query': 'laptop fox', 'fields': ['a', 'b^2']}}), ('multi_match, cross_fields', {'multi_match': {'query': 'laptop fox', 'fields': ['a', 'e'], 'type': 'cross_fields'}}), ('a word on its own', {'term': {'a': 'laptop'}})]
for name, q in ASKED: word(f'synonyms when searching, {name}', q, supported='cross_fields' not in name)
for name, q in [('match', {'match': {'b': 'laptop fox'}}), ('match_phrase', {'match_phrase': {'b': 'red laptop'}}), ('term', {'term': {'b': 'jog'}})]: word(f'synonyms when storing, {name}', q, {'b': {}})
for name, q in [('one word', {'match': {'c': 'lapt'}}), ('two', {'match': {'c': {'query': 'no fo', 'operator': 'and'}}})]: word(f'n-grams, {name}', q, {'c': {}})
for name, q in [('a part', {'match': {'d': 'shot'}}), ('joined', {'match': {'d': 'powershot'}}), ('phrase', {'match_phrase': {'d': 'power shot'}})]: word(f'word parts, {name}', q)
word('html_strip', {'match': {'e': 'laptop'}}, {'e': {'number_of_fragments': 0}}); word('html_strip, a tag', {'match': {'e': 'class'}}); word('french', {'match': {'f': 'cheval national'}}, {'f': {}})
word('highlight synonyms', {'match': {'a': 'laptop tv'}}, {'a': {}})
case('synonym set: PUT a rule', 'PUT', '/_synonyms/things/nb', {'synonyms': 'laptop => fox'}, reloaded)
case('synonym set: PUT a new rule', 'PUT', '/_synonyms/things/r', {'synonyms': 'red, cheap'}, reloaded)
word('a changed set', {'match': {'a': 'red laptop'}})
case('synonym set: a rule, without a refresh', 'PUT', '/_synonyms/things/r?refresh=false', {'synonyms': 'red, big'}, lambda r: r)
word('a set that is not read yet', {'match': {'a': 'red laptop'}})
case('synonym set: _reload_search_analyzers', 'POST', f'{W}/_reload_search_analyzers', None, reloaded)
word('a set that is read again', {'match': {'a': 'red laptop'}})
case('synonym set: _reload_search_analyzers, another set', 'GET', f'{W}/_reload_search_analyzers?resource=nope', None, reloaded)
case('synonym set: GET', 'GET', '/_synonyms/things', None, lambda r: r); case('synonym set: GET, a page', 'GET', '/_synonyms/things?from=1&size=2', None, lambda r: r)
case('synonym set: GET a rule', 'GET', '/_synonyms/things/nb', None, lambda r: r); case('synonym set: GET a rule that is not there', 'GET', '/_synonyms/things/nope')
case('synonym set: GET all', 'GET', '/_synonyms', None, lambda r: [x for x in r['results'] if x['synonyms_set'] == 'things'])
for name, rule in [('empty', ''), ('two arrows', 'a => b => c'), ('nothing after the arrow', 'a => ')]: case(f'synonym set: a wrong rule, {name}', 'PUT', '/_synonyms/things/bad', {'synonyms': rule})
case('synonym set: PUT, append', 'PUT', '/_synonyms/things?append=true', {'synonyms_set': [{'id': 'r', 'synonyms': 'red, cheap'}, {'id': 'w', 'synonyms': 'fox, wolf'}]}, reloaded)
case('synonym set: GET what was appended', 'GET', '/_synonyms/things', None, lambda r: r)
case('synonym set: PUT, not a set', 'PUT', '/_synonyms/things', {'rules': []})
case('synonym set: DELETE a rule', 'DELETE', '/_synonyms/things/nb', None, reloaded); case('synonym set: DELETE a rule that is not there', 'DELETE', '/_synonyms/things/nb')
word('a set without that rule', {'match': {'a': 'red laptop'}})
case('synonym set: PUT another set', 'PUT', '/_synonyms/more', {'synonyms_set': [{'id': 'a', 'synonyms': 'red, crimson'}, {'id': 'z', 'synonyms': 'red, scarlet'}]}, reloaded)
case('analyze: several synonym sets', 'POST', '/_analyze', {'text': 'red fox', 'tokenizer': 'standard', 'filter': [{'type': 'synonym_graph', 'synonyms_set': ['things', 'more', 'nope'], 'updateable': True}]}, analyzed)
case('analyze: a set that has to be there', 'POST', '/_analyze', {'text': 'red', 'tokenizer': 'standard', 'filter': [{'type': 'synonym', 'synonyms_set': 'nope', 'updateable': True, 'lenient': False}]})
case('synonym set: DELETE another set', 'DELETE', '/_synonyms/more', None, lambda r: r)
case('index: _mapping, search analyzers', 'GET', f'{W}/_mapping', None, lambda r: r['words']['mappings'])
case('index: _settings, analyzers', 'GET', f'{W}/_settings', None, lambda r: r['words']['settings']['index']['analysis'])
case('synonym set: DELETE while in use', 'DELETE', '/_synonyms/things'); case('index: DELETE with synonyms', 'DELETE', W)
case('synonym set: DELETE', 'DELETE', '/_synonyms/things', None, lambda r: r); case('synonym set: GET missing', 'GET', '/_synonyms/things')
case('index: a set when storing', 'PUT', W, {'settings': {'analysis': {'filter': {'f': {'type': 'synonym', 'synonyms_set': 'things', 'updateable': True}}, 'analyzer': {'a': {'tokenizer': 'standard', 'filter': ['f']}}}}, 'mappings': {'properties': {'a': {'type': 'text', 'analyzer': 'a'}}}})

case('index: DELETE', 'DELETE', I)
case('index: DELETE missing', 'DELETE', I)

# ---- several indexes, aliases, templates ----------------------------------------------------------------------------
# Logs by month and by app. `level` is a keyword in two of them, `ms` has two types of number, `extra` exists in one only.
def everything(r):
    """The whole answer, with the names of the indexes and how many were searched."""
    if isinstance(r, dict) and 'shard' in r: return [r['index'], r['reason']['type'], r['reason']['reason']]
    if isinstance(r, dict): return {k: everything(v) for k, v in r.items() if k not in ('took', 'terminated_early', '_scroll_id', 'pit_id', 'index_uuid', 'uuid', 'creation_date', 'version', 'provided_name', 'modified_date_millis', 'created_date_millis')}
    return [everything(v) for v in r] if isinstance(r, list) else r
def logs(name, body, ix='sv-*', get=everything, **kw): case(f'several: {name}', 'POST', f'/{ix}/_search', {'track_total_hits': True, **body}, get, **kw)
one_shard = {'number_of_shards': 1, 'number_of_replicas': 0}
case('template: a component', 'PUT', '/_component_template/sv-common', {'template': {'mappings': {'properties': {'at': {'type': 'date'}, 'level': {'type': 'keyword'}, 'msg': {'type': 'text'}}}}, '_meta': {'by': 'tests'}}, whole)
case('template: an index template', 'PUT', '/_index_template/sv', {'index_patterns': ['sv-*'], 'priority': 900, 'composed_of': ['sv-common'], 'template': {'settings': one_shard, 'mappings': {'properties': {'ms': {'type': 'integer'}}}, 'aliases': {'sv_all': {}, 'sv_errors': {'filter': {'term': {'level': 'error'}}}}}}, whole)
case('template: a clash', 'PUT', '/_index_template/sv2', {'index_patterns': ['sv-0*'], 'priority': 900})
case('template: a missing component', 'PUT', '/_index_template/sv2', {'index_patterns': ['svx-*'], 'composed_of': ['nope']})
case('template: a wrong mapping', 'PUT', '/_component_template/sv-wrong', {'template': {'mappings': {'properties': {'a': {'type': 'nope'}}}}})
case('template: GET', 'GET', '/_index_template/sv', None, everything); case('template: GET a component', 'GET', '/_component_template/sv-*', None, everything)
case('template: GET missing', 'GET', '/_index_template/nope'); case('template: GET two', 'GET', '/_index_template/sv,sv2'); case('template: HEAD', 'HEAD', '/_index_template/sv'); case('template: HEAD missing', 'HEAD', '/_index_template/nope')
case('template: _simulate_index', 'POST', '/_index_template/_simulate_index/sv-9', None, lambda r: [r['template']['mappings'], r['template']['aliases']])
case('template: DELETE a component in use', 'DELETE', '/_component_template/sv-common')
r = random.Random(7)
def entry(i, app): return {'at': f'2025-{1 + i % 6:02}-{1 + i % 28:02}T{i % 24:02}:00:00Z', 'level': r.choice(['info', 'info', 'warn', 'error']), 'msg': ' '.join(r.choices('disk full slow query started stopped timeout retry user login'.split(), k=r.randint(2, 7))), 'ms': r.randint(1, 900), 'app': app}
case('several: made by the template', 'POST', '/_bulk?refresh=true', lines(*(x for i in range(120) for x in ({'index': {'_index': f'sv-{i % 2 + 1}', '_id': str(i)}}, entry(i, 'web')))), bulk, NDJSON)
case('several: its mapping', 'GET', '/sv-1/_mapping', None, whole); case('several: its aliases', 'GET', '/sv-1/_alias', None, whole)
case('several: a third index', 'PUT', '/sv-3', {'settings': one_shard, 'mappings': {'properties': {'ms': {'type': 'double'}, 'extra': {'type': 'integer'}, 'level': {'type': 'text', 'fielddata': False}}}}, whole)
case('several: ...with records', 'POST', '/sv-3/_bulk?refresh=true', lines(*(x for i in range(120, 160) for x in ({'index': {'_id': str(i)}}, {**entry(i, 'jobs'), 'ms': i / 8, 'extra': i % 5, 'at': f'2026-01-{1 + i % 28:02}T00:00:00Z'}))), bulk, NDJSON)
two = 'sv-1,sv-2'
logs('match', {'query': {'match': {'msg': 'disk timeout'}}}); logs('a list of names', {'query': {'match': {'msg': 'disk'}}}, two)
logs('sorted', {'sort': [{'at': 'desc'}, {'ms': 'asc'}], 'size': 25}); logs('sorted, from', {'sort': ['ms', 'at'], 'size': 7, 'from': 40})
logs('sorted by index', {'sort': [{'_index': 'desc'}, {'at': 'asc'}], 'size': 12}); logs('search_after', {'sort': ['ms', 'at'], 'size': 7, 'search_after': [40, '2025-02-01']})
logs('a field that one index has', {'sort': [{'extra': 'asc'}, 'at'], 'size': 5}); logs('...unmapped_type', {'sort': [{'extra': {'order': 'desc', 'unmapped_type': 'integer'}}, 'at'], 'size': 60})
logs('_index', {'query': {'term': {'_index': 'sv-2'}}, 'sort': ['at'], 'size': 4}); logs('_index, a pattern', {'query': {'wildcard': {'_index': 'sv-*2'}}, 'size': 3})
logs('indices_boost', {'indices_boost': [{'sv-2': 3}, {'sv-*': 0.5}], 'query': {'match': {'msg': 'login'}}}); logs('collapse', {'collapse': {'field': 'app.keyword', 'inner_hits': {'name': 'last', 'size': 2, 'sort': [{'at': 'desc'}]}}, 'sort': ['at']})
logs('highlight', {'query': {'match': {'msg': 'slow query'}}, 'highlight': {'fields': {'msg': {}}}, 'size': 5}); logs('suggest', {'suggest': {'s': {'text': 'tiemout', 'term': {'field': 'msg'}}}, 'size': 0})
logs('a range of dates that skips an index', {'query': {'range': {'at': {'gte': '2026-01-05'}}}, 'sort': ['at'], 'size': 5}); logs('...that skips all of them', {'query': {'range': {'at': {'gte': '2030-01-01'}}}, 'sort': ['at']})
logs('an error in one index', {'sort': [{'level': 'asc'}, 'at'], 'size': 3}, get=lambda r: [r['_shards']['failed'], len(r['_shards']['failures']), r['_shards']['failures'][0]['index'], total(r), ordered(r)]); logs('an error in all', {'sort': ['msg']})
logs('terms', {'size': 0, 'aggs': {'a': {'terms': {'field': 'app.keyword'}, 'aggs': {'s': {'stats': {'field': 'ms'}}}}}}); logs('_index as terms', {'size': 0, 'aggs': {'a': {'terms': {'field': '_index'}}}})
logs('terms on two types', {'size': 0, 'aggs': {'a': {'terms': {'field': 'ms', 'size': 5, 'order': {'_key': 'desc'}}}}}); logs('date_histogram', {'size': 0, 'aggs': {'a': {'date_histogram': {'field': 'at', 'calendar_interval': 'month'}, 'aggs': {'m': {'avg': {'field': 'ms'}}, 'c': {'cardinality': {'field': 'app.keyword'}}}}}})
logs('range, filters, missing', {'size': 0, 'aggs': {'r': {'range': {'field': 'ms', 'ranges': [{'to': 100}, {'from': 100}]}}, 'f': {'filters': {'filters': {'web': {'term': {'app.keyword': 'web'}}, 'disk': {'match': {'msg': 'disk'}}}}}, 'm': {'missing': {'field': 'extra'}}, 'h': {'histogram': {'field': 'ms', 'interval': 200}}}})
logs('more aggregations', {'size': 0, 'aggs': {'p': {'percentiles': {'field': 'ms'}}, 'e': {'extended_stats': {'field': 'ms'}}, 'd': {'date_histogram': {'field': 'at', 'calendar_interval': 'month'}, 'aggs': {'m': {'max': {'field': 'ms'}}, 'c': {'derivative': {'buckets_path': 'm'}}, 'x': {'missing': {'field': 'extra'}}}}, 'b': {'stats_bucket': {'buckets_path': 'd>m'}}, 'g': {'global': {}}}}, 'sv-2,sv-3')
logs('composite', {'size': 0, 'aggs': {'c': {'composite': {'size': 5, 'sources': [{'i': {'terms': {'field': 'app.keyword'}}}, {'d': {'date_histogram': {'field': 'at', 'calendar_interval': 'month'}}}]}, 'aggs': {'t': {'top_hits': {'size': 1, 'sort': ['at', 'ms']}}}}}}); logs('top_hits', {'size': 0, 'aggs': {'t': {'top_hits': {'size': 4, 'sort': [{'at': 'desc'}, 'ms']}}, 'm': {'top_metrics': {'metrics': {'field': 'at'}, 'sort': {'ms': 'desc'}}}}}, 'sv-1,sv-2'); logs('top_hits, by two types', {'size': 0, 'aggs': {'t': {'top_hits': {'sort': ['ms']}}}}, supported=False)
logs('a name that is missing', {}, 'sv-1,nope'); logs('a pattern without any, and a name', {'size': 0}, 'sv-1,sv-n*'); logs('a pattern without any', {}, 'nope-*'); logs('left out', {'size': 0}, 'sv-*,-sv-1')
case('several: ignore_unavailable', 'POST', '/sv-1,nope/_search?ignore_unavailable=true', {'size': 0}, everything); case('several: allow_no_indices=false', 'POST', '/nope-*/_search?allow_no_indices=false', {'size': 0})
case('several: _count', 'POST', '/sv-*/_count', {'query': {'match': {'msg': 'retry'}}}, everything); case('several: _msearch', 'POST', '/_msearch', lines({'index': 'sv-*'}, {'size': 1, 'sort': ['at', 'ms']}, {'index': ['sv-1', 'sv-3']}, {'size': 0, 'track_total_hits': True}), lambda r: [[total(x), sources(x)] for x in r['responses']], NDJSON)
case('several: _settings of none', 'PUT', '/nope-*/_settings?allow_no_indices=true', {'index': {'refresh_interval': '2s'}}, whole); case('several: _field_caps', 'GET', '/sv-*/_field_caps?fields=ms,level,extra', None, everything); case('several: _mget', 'POST', '/_mget', {'docs': [{'_index': 'sv-1', '_id': '0'}, {'_index': 'sv-3', '_id': '121'}, {'_index': 'sv-3', '_id': '0'}]}, lambda r: [[d['_index'], d['found'], d.get('_source')] for d in r['docs']])
case('several: _update_by_query', 'POST', '/sv-*/_update_by_query?refresh=true', {'query': {'term': {'extra': 3}}}, whole); case('several: _delete_by_query', 'POST', '/sv-*/_delete_by_query?refresh=true', {'query': {'term': {'extra': 4}}}, whole); logs('...what is left', {'size': 0})
logs('function_score on a field that one index has', {'query': {'function_score': {'field_value_factor': {'field': 'extra'}}}, 'size': 3})
# Nothing to search is no reason to accept what makes no sense.
logs('no index, unknown query', {'query': {'nope': {}}}, 'nope-*'); logs('no index, unknown aggregation', {'sort': ['x'], 'aggs': {'a': {'nope': {}}}}, 'nope-*'); logs('no index, unknown fields', {'sort': ['x'], 'query': {'nested': {'path': 'y', 'query': {'match_all': {}}}}, 'aggs': {'a': {'terms': {'field': 'z'}}}}, 'nope-*')
case('several: no index, _count', 'POST', '/nope-*/_count', {'query': {'nope': {}}}); case('several: no index, _delete_by_query', 'POST', '/nope-*/_delete_by_query', {'query': {'nope': {}}})
# Aliases: one of the template's has a filter. The rest are made here.
def alias(name, *actions, **kw): case(f'alias: {name}', 'POST', '/_aliases', {'actions': list(actions)}, whole, **kw)
logs('through an alias', {'size': 3, 'sort': ['at', 'ms']}, 'sv_all'); logs('through a filter', {'size': 3, 'sort': ['at', 'ms']}, 'sv_errors'); logs('an index and its filter', {'size': 0}, 'sv_errors,sv-1')
alias('add', {'add': {'index': 'sv-3', 'alias': 'sv_jobs'}}, {'add': {'indices': ['sv-1', 'sv-2'], 'alias': 'sv_web', 'is_write_index': False}}); logs('an alias of two', {'size': 0}, 'sv_web')
case('alias: write through one', 'PUT', '/sv_jobs/_doc/a?refresh=true', {'msg': 'through the alias'}, lambda r: [r['_index'], r['result']]); case('alias: write to two', 'PUT', '/sv_web/_doc/a', {'msg': 'x'})
alias('the one to write to', {'add': {'index': 'sv-2', 'alias': 'sv_web', 'is_write_index': True}}); case('alias: ...write', 'PUT', '/sv_web/_doc/a?refresh=true', {'msg': 'x'}, lambda r: [r['_index'], r['result']])
case('alias: GET a record', 'GET', '/sv_jobs/_doc/a', None, lambda r: [r['_index'], r['_source']]); case('alias: GET a record through two', 'GET', '/sv_web/_doc/a')
case('alias: GET', 'GET', '/_alias/sv_*', None, everything); case('alias: HEAD', 'HEAD', '/_alias/sv_web'); case('alias: HEAD missing', 'HEAD', '/_alias/nope'); case('alias: GET missing', 'GET', '/_alias/sv_web,nope')
for n in ('-sv_web,sv*,-sv_all', 'nope,-n*', 'sv_web,-sv_web', 'nope,also', 'sv_*,-sv_web,nope'): case(f'alias: GET {n}', 'GET', f'/sv-*/_alias/{n}', None, everything)
logs('what stands out, through a filter', {'size': 0, 'query': {'range': {'ms': {'gte': 100}}}, 'aggs': {'s': {'significant_terms': {'field': 'app.keyword', 'min_doc_count': 1}}, 'c': {'significant_terms': {'field': 'app.keyword', 'min_doc_count': 1, 'percentage': {}}}}}, 'sv_errors')
alias('must_exist when adding', {'add': {'index': 'sv-1', 'alias': 'x', 'must_exist': True}}); alias('must_exist when removing an index', {'remove_index': {'index': 'sv-1', 'must_exist': True}})
case('alias: text for true', 'PUT', '/sv-5', {'aliases': {'x': {'is_write_index': 'true'}}}); case('alias: a number for routing', 'PUT', '/sv-5', {'aliases': {'x': {'routing': 5}}})
case('alias: PUT with a filter', 'PUT', '/sv-3/_alias/sv_odd', {'filter': {'terms': {'extra': [1, 3]}}}, whole); logs('...search it', {'size': 0}, 'sv_odd'); case('alias: a wrong filter', 'PUT', '/sv-3/_alias/sv_bad', {'filter': {'nope': {}}}); case('alias: named like an index', 'PUT', '/sv-3/_alias/sv-1')
case('index: named like an alias', 'PUT', '/sv_web'); case('index: DELETE an alias', 'DELETE', '/sv_web'); alias('remove one that is missing', {'remove': {'index': 'sv-1', 'alias': 'nope'}})
alias('swap an index', {'add': {'index': 'sv-2', 'alias': 'sv_now'}}, {'remove_index': {'index': 'sv-1'}}); logs('...after', {'size': 0}, 'sv_web'); case('alias: ...the index is gone', 'HEAD', '/sv-1')
case('alias: DELETE', 'DELETE', '/sv-3/_alias/sv_odd', None, whole); case('alias: ...is gone', 'HEAD', '/_alias/sv_odd'); case('alias: in the settings of an index', 'PUT', '/sv-4', {'settings': one_shard, 'aliases': {'sv_new': {'is_hidden': True}}}, whole); case('alias: ...shown', 'GET', '/sv-4', None, lambda r: r['sv-4']['aliases'])
case('alias: of a data stream', 'PUT', '/_index_template/sv-stream', {'index_patterns': ['svs-*'], 'data_stream': {}}, supported=False)
case('template: DELETE', 'DELETE', '/_index_template/sv', None, whole); case('template: DELETE the component', 'DELETE', '/_component_template/sv-common', None, whole); case('template: DELETE missing', 'DELETE', '/_index_template/sv')
case('index: DELETE two', 'DELETE', '/sv-2,sv-3', None, whole)

# ---- places, ranges and addresses -----------------------------------------------------------------------------------
G = '/places'
def places(name, body, get=whole, **kw): case(f'places: {name}', 'POST', f'{G}/_search', {'size': 20, **body}, get, **kw)
case('places: index', 'PUT', G, {'mappings': {'properties': {'name': {'type': 'keyword'}, 'at': {'type': 'geo_point'}, 'area': {'type': 'geo_shape'}, 'open': {'type': 'integer_range'}, 'season': {'type': 'date_range', 'format': 'yyyy-MM-dd||yyyy-MM'}, 'grade': {'type': 'double_range'}, 'from': {'type': 'ip'}, 'net': {'type': 'ip_range'},
    'loose': {'type': 'geo_point', 'ignore_malformed': True, 'null_value': '0,0'}, 'visits': {'type': 'nested', 'properties': {'at': {'type': 'geo_point'}, 'by': {'type': 'keyword'}, 'n': {'type': 'integer'}}}}}})
square = lambda lon, lat, r, turn=1: [[[lon - r, lat - r], [lon + r, lat - r], [lon + r, lat + r], [lon - r, lat + r], [lon - r, lat - r]][::turn]]
PLACES = {'dam': {'at': {'lat': 52.3731, 'lon': 4.8926}, 'area': {'type': 'Polygon', 'coordinates': square(4.89, 52.37, .1)}, 'open': {'gte': 9, 'lt': 17}, 'season': {'gte': '2024-04', 'lte': '2024-09'}, 'grade': {'gte': 7.5}, 'from': ['10.0.0.5', '10.0.1.7'], 'net': '10.0.0.0/24', 'visits': [{'at': '52.36,4.88', 'by': 'ann', 'n': 3}, {'at': '48.85,2.35', 'by': 'bob', 'n': 1}]},
          'tower': {'at': [2.2945, 48.8584], 'area': 'POLYGON ((2.2 48.8, 2.4 48.8, 2.4 48.9, 2.2 48.9, 2.2 48.8))', 'open': [{'gte': 6, 'lte': 11}, {'gte': 14, 'lte': 23}], 'season': {'lte': '2024-06-15'}, 'grade': {'gt': 3, 'lte': 6.5}, 'from': '192.168.1.1', 'net': {'gte': '192.168.0.0', 'lt': '192.169.0.0'}, 'visits': [{'at': [2.3, 48.86], 'by': 'ann', 'n': 9}]},
          'bridge': {'at': '37.8199,-122.4783', 'area': {'type': 'LineString', 'coordinates': [[-122.4769, 37.8078], [-122.4796, 37.8324]]}, 'open': {'gte': 0, 'lte': 24}, 'season': {'gte': '2024-01-01'}, 'from': '2001:db8::1', 'net': '2001:db8::/32'},
          'opera': {'at': 'POINT (151.2153 -33.8568)', 'area': {'type': 'Point', 'coordinates': [151.2153, -33.8568]}, 'open': {'gt': 8, 'lt': 20}, 'grade': {'gte': 9, 'lt': 10}, 'from': '10.0.1.200', 'visits': [{'at': '-33.86,151.2', 'by': 'cat', 'n': 5}, {'by': 'bob', 'n': 2}]},
          'atoll': {'at': ['-17.0,179.9', '-17.1,-179.9'], 'area': {'type': 'Polygon', 'coordinates': [[[179, -18], [-179, -18], [-179, -16], [179, -16], [179, -18]]]}, 'season': {'gte': '2024-05-10', 'lte': '2024-05-10'}}, 'pole': {'at': [5, 89.9], 'open': {}, 'loose': [None, '95,1', '52,4']}, 'hash': {'at': 'u173zq', 'loose': 'nope'}, 'nowhere': {}}
case('places: records', 'POST', f'{G}/_bulk?refresh=true', lines(*(x for i, d in PLACES.items() for x in ({'index': {'_id': i}}, {'name': i, **d}))), bulk, NDJSON)
for name, d in {'off the map': {'at': [200, 95]}, 'a point of words': {'at': 'here'}, 'a ring that is open': {'area': {'type': 'Polygon', 'coordinates': [[[0, 0], [1, 0], [1, 1]]]}}, 'an unknown shape': {'area': {'type': 'Blob', 'coordinates': []}}, 'a range the wrong way round': {'open': {'gte': 5, 'lte': 1}}, 'a number for a range': {'open': 5}, 'an unknown end': {'open': {'from': 5}}, 'an address of words': {'from': 'here'}, 'a network that is none': {'net': '10.0.0.0/99'}}.items(): case(f'places: {name}', 'PUT', f'{G}/_doc/bad?refresh=true', d)
here = {'lat': 52.37, 'lon': 4.9}; by_name = {'sort': 'name', '_source': False}
found = lambda name, q, **kw: places(name, {'query': q, **by_name}, ids, **kw)
for d in ('1km', '100mi', '1000km', '9000000', '20000km'): found(f'within {d}', {'geo_distance': {'distance': d, 'at': here}})
found('within a distance, on a plane', {'geo_distance': {'distance': '430km', 'at': [4.9, 52.37], 'distance_type': 'plane'}}); found('within a distance of a geohash', {'geo_distance': {'distance': '10km', 'at': 'u173z'}}); found('any number for a distance', {'geo_distance': {'distance': 'far', 'at': here}}); found('distance of a word', {'geo_distance': {'distance': '1km', 'name': here}})
for name, box in {'box': {'top_left': [2, 53], 'bottom_right': [5, 48]}, 'box around the back': {'top': 0, 'left': 170, 'bottom': -40, 'right': -170}, 'box in WKT': {'wkt': 'BBOX (-130, 0, 60, 30)'}, 'box upside down': {'top': 1, 'left': 0, 'bottom': 5, 'right': 1}, 'box without a side': {'top': 1, 'left': 0, 'bottom': 0}}.items(): found(name, {'geo_bounding_box': {'at': box}})
found('polygon', {'geo_polygon': {'at': {'points': [[0, 45], [10, 45], [5, 55]]}}}, supported=None)
for r in ('intersects', 'within', 'disjoint', 'contains'):
    for name, s in {'square': {'type': 'polygon', 'coordinates': square(4.89, 52.37, .05)}, 'large square': {'type': 'Polygon', 'coordinates': square(3, 50, 5, -1)}, 'envelope': {'type': 'envelope', 'coordinates': [[178, -10], [-178, -20]]}, 'line': 'LINESTRING (2 48.85, 3 48.85)', 'point': 'POINT (2.3 48.85)', 'circle': {'type': 'circle', 'coordinates': [2.3, 48.85], 'radius': '20km'}}.items():
        for f in ('area', 'at'): found(f'{f} {r} {name}', {'geo_shape': {f: {'shape': s, 'relation': r}}})
found('cell', {'geo_grid': {'at': {'geohash': 'u17'}}}); found('tile', {'geo_grid': {'at': {'geotile': '3/4/2'}}}); found('hexagon', {'geo_grid': {'at': {'geohex': '811fbffffffffff'}}}, supported=None); found('has a place', {'exists': {'field': 'at'}}); found('has an area', {'exists': {'field': 'area'}}); found('ignored', {'exists': {'field': '_ignored'}})
found('a term for a point', {'term': {'at': '1,1'}}); found('a match for a shape', {'match': {'area': 'x'}}); found('visited near here', {'nested': {'path': 'visits', 'query': {'bool': {'filter': [{'geo_distance': {'distance': '50km', 'visits.at': here}}, {'term': {'visits.by': 'ann'}}]}}}})
places('scores of points and areas', {'query': {'bool': {'should': [{'geo_distance': {'distance': '10km', 'at': here}}, {'geo_shape': {'area': {'shape': 'POINT (4.89 52.37)'}}}, {'geo_shape': {'area': {'shape': 'POINT (4.89 52.37)'}, 'boost': 3}}]}}}, ranked)
places('nearer is better', {'query': {'distance_feature': {'field': 'at', 'origin': here, 'pivot': '100km'}}}, ranked)
for f in ('gauss', 'exp', 'linear'): places(f'{f} by distance', {'query': {'function_score': {'query': {'exists': {'field': 'at'}}, f: {'at': {'origin': here, 'scale': '500km', 'offset': '5km', 'decay': .4}}, 'min_score': 1e-6}}}, ranked)
places('sort by distance', {'sort': [{'_geo_distance': {'at': here, 'order': 'asc', 'unit': 'km'}}, 'name']}, ordered); places('farthest first, from two', {'sort': [{'_geo_distance': {'at': [here, [150, -33]], 'order': 'desc', 'mode': 'min', 'distance_type': 'plane'}}, 'name']}, ordered)
places('sort by the nearest visit', {'sort': [{'_geo_distance': {'visits.at': here, 'nested': {'path': 'visits', 'filter': {'range': {'visits.n': {'gte': 2}}}}}}, 'name']}, ordered); places('sort by visits', {'sort': [{'visits.n': {'order': 'desc', 'mode': 'sum', 'nested': {'path': 'visits', 'filter': {'terms': {'visits.by': ['ann', 'cat']}}}}}, 'name']}, ordered); places('sort by a point', {'sort': 'at'}); places('sort by distance to a word', {'sort': {'_geo_distance': {'name': here}}})
for r in (None, 'within', 'contains', 'disjoint'):
    more = {'relation': r} if r else {}
    found(f'open {r}', {'range': {'open': {'gte': 9, 'lt': 12, **more}}}); found(f'season {r}', {'range': {'season': {'gte': '2024-05', 'lte': '2024-06', **more}}}); found(f'grade {r}', {'range': {'grade': {'gt': 6, 'lte': 9.5, **more}}}); found(f'net {r}', {'range': {'net': {'gte': '10.0.0.7', 'lte': '10.0.0.9', **more}}})
found('open at', {'term': {'open': 12}}); found('open at a half', {'term': {'open': 12.5}}); found('season has', {'term': {'season': '2024-05-10'}}); found('net has', {'term': {'net': '192.168.7.7'}}); found('has hours', {'exists': {'field': 'open'}}); found('hours of words', {'match': {'open': 'early'}})
for v in ('10.0.0.5', '10.0.0.0/16', '2001:db8::/64', '::ffff:10.0.0.5', '10.0.0'): found(f'from {v}', {'term': {'from': v}})
found('from a range', {'range': {'from': {'gt': '10.0.0.5', 'lte': '192.168.1.1'}}}); found('from two', {'terms': {'from': ['10.0.0.5', '2001:db8::1']}}); found('from a pattern', {'wildcard': {'from': '10.*'}}); places('sort by address', {'sort': [{'from': 'desc'}, 'name']}, ordered)
places('fields', {**by_name, 'fields': ['at', 'area', 'open', 'season', 'grade', 'from', 'net', 'loose', 'visits.*', {'field': 'at', 'format': 'wkt'}]}); places('fields in WKT', {**by_name, 'fields': [{'field': 'at', 'format': 'wkt'}, {'field': 'area', 'format': 'wkt'}, {'field': 'season', 'format': 'yyyy'}]}); places('columns', {**by_name, 'docvalue_fields': ['at', 'open', 'season', 'grade', 'from', 'net', 'loose']})
counted = lambda name, a, **kw: places(f'count {name}', {'size': 0, 'aggs': {'x': a}}, aggs, **kw)
for n in (1, 4, 12): counted(f'geohashes of {n}', {'geohash_grid': {'field': 'at', 'precision': n}})
for n in (0, 3, 29): counted(f'tiles at {n}', {'geotile_grid': {'field': 'at', 'precision': n, 'size': 5}, 'aggs': {'c': {'geo_centroid': {'field': 'at'}}}})
counted('tiles in a box', {'geotile_grid': {'field': 'at', 'precision': 4, 'bounds': {'top_left': [0, 60], 'bottom_right': [170, -40]}}}); counted('geohashes in a box', {'geohash_grid': {'field': 'at', 'precision': 2, 'bounds': {'top_left': [0, 45], 'bottom_right': [-1, -90]}}}); counted('hexagons', {'geohex_grid': {'field': 'at'}}, supported=None); counted('geohashes of 13', {'geohash_grid': {'field': 'at', 'precision': 13}})
counted('by distance', {'geo_distance': {'field': 'at', 'origin': here, 'unit': 'km', 'ranges': [{'to': 100}, {'from': 100, 'to': 1000}, {'from': 1000, 'key': 'far'}]}, 'aggs': {'n': {'terms': {'field': 'name'}}}}); counted('the box around', {'geo_bounds': {'field': 'at'}}); counted('the box, not around the back', {'geo_bounds': {'field': 'at', 'wrap_longitude': False}}); counted('the box of the areas', {'geo_bounds': {'field': 'area'}}); counted('the middle', {'geo_centroid': {'field': 'at'}}); counted('the average of points', {'avg': {'field': 'at'}})
counted('pages of tiles', {'composite': {'size': 3, 'sources': [{'t': {'geotile_grid': {'field': 'at', 'precision': 2, 'order': 'desc'}}}, {'n': {'terms': {'field': 'name'}}}]}}); counted('pages of tiles, the next', {'composite': {'size': 3, 'sources': [{'t': {'geotile_grid': {'field': 'at', 'precision': 2, 'order': 'desc'}}}, {'n': {'terms': {'field': 'name'}}}], 'after': {'t': '2/2/1', 'n': 'dam'}}})
counted('hours', {'histogram': {'field': 'open', 'interval': 6, 'hard_bounds': {'min': 0, 'max': 24}}}); counted('months', {'date_histogram': {'field': 'season', 'calendar_interval': 'month', 'hard_bounds': {'min': '2024-03', 'max': '2024-10'}}}); counted('ranges', {'value_count': {'field': 'open'}}); counted('different ranges', {'cardinality': {'field': 'net'}}); counted('without a range', {'missing': {'field': 'grade'}}); counted('the average of ranges', {'avg': {'field': 'open'}}); counted('terms of ranges', {'terms': {'field': 'open'}})
counted('addresses', {'terms': {'field': 'from'}}); counted('ranges of addresses', {'ip_range': {'field': 'from', 'ranges': [{'to': '10.0.1.0'}, {'mask': '10.0.1.0/25'}, {'from': '10.0.1.0', 'key': 'rest'}]}}); counted('networks', {'ip_prefix': {'field': 'from', 'prefix_length': 24, 'append_prefix_length': True}}); counted('networks of 6', {'ip_prefix': {'field': 'from', 'prefix_length': 64, 'is_ipv6': True, 'keyed': True}}); counted('networks of 99', {'ip_prefix': {'field': 'from', 'prefix_length': 99}})
case('places: mapping', 'GET', f'{G}/_mapping', None, lambda r: r['places']); case('places: delete the far ones', 'POST', f'{G}/_delete_by_query?refresh=true', {'query': {'bool': {'must_not': [{'geo_distance': {'distance': '1000km', 'at': here}}]}}}, lambda r: r['deleted']); found('...what is left', {'match_all': {}})

# ---- vectors ----------------------------------------------------------------------------------------------------------
# Those of `flat` fields are compared one by one, as Speir does it. With `hnsw` Elasticsearch may miss some of the nearest, but not
# among as few records as these. Where it keeps vectors in fewer bits (the default), its scores are estimates.
V = '/near'
def vector(like, dims=4, **o): return {'type': 'dense_vector', 'dims': dims, 'similarity': like, 'index_options': {'type': 'flat'}, **o}
case('index: near', 'PUT', V, {'mappings': {'properties': {
    'n': {'type': 'integer'}, 'word': {'type': 'text'}, 'kind': {'type': 'keyword'}, 'v': vector('cosine', index_options={'type': 'hnsw'}), 'l': vector('l2_norm'), 'd': vector('dot_product'), 'p': vector('max_inner_product'),
    'b': vector('cosine', element_type='byte'), 'bl': vector('l2_norm', element_type='byte'), 'bd': vector('dot_product', element_type='byte'), 'bits': vector('l2_norm', 16, element_type='bit'), 'h': vector('cosine', element_type='bfloat16'),
    'x': {'type': 'dense_vector', 'dims': 4, 'index': False}, 'parts': {'type': 'nested', 'properties': {'v': vector('l2_norm', 2), 'kind': {'type': 'keyword'}, 'm': {'type': 'integer'}}},
    's': {'type': 'sparse_vector'}, 'rank': {'type': 'rank_feature'}, 'low': {'type': 'rank_feature', 'positive_score_impact': False}, 'topics': {'type': 'rank_features'}}}})
def pointing(n=150):
    r = random.Random(11)
    def some(k=4, wide=1.0): return [round(r.uniform(-wide, wide), 3) for _ in range(k)]
    def unit(): v = some(); size = math.sqrt(sum(x * x for x in v)); return [x / size for x in v]
    for i in range(n):
        d = {'n': i, 'word': ' '.join(r.choices('red fox lamp desk oak box'.split(), k=r.randint(1, 5))), 'kind': r.choice('abc'), 'v': some(), 'l': some(wide=5), 'd': unit(), 'p': some(wide=3), 'b': [r.randint(-128, 127) for _ in range(4)], 'bl': [r.randint(-9, 9) for _ in range(4)],
             'bd': [r.randint(-128, 127) for _ in range(4)], 'bits': [r.randint(-128, 127), r.randint(-128, 127)], 'h': some(), 'x': some(), 'parts': [{'v': some(2), 'kind': r.choice('ab'), 'm': r.randint(0, 9)} for _ in range(r.randint(0, 3))],
             's': {t: round(r.uniform(0.1, 4), 2) for t in r.sample(['red', 'blue', 'dot.ted', 'green', 'gray'], r.randint(1, 4))}, 'rank': r.randint(1, 500), 'low': round(r.uniform(0.5, 90), 2), 'topics': {t: r.randint(1, 60) for t in r.sample('news food art'.split(), r.randint(1, 3))}}
        for k in r.sample(list(d), r.choice([0, 0, 2])): d.pop(k) if k != 'n' else None
        yield d
case('doc: near', 'POST', f'{V}/_bulk?refresh=true', lines(*(x for d in pointing() for x in ({'index': {'_id': str(d['n'])}}, d))), bulk, NDJSON)
case('index: GET near', 'GET', f'{V}/_mapping', None, lambda r: r['near']['mappings'])
def near(name, body, get=whole, **kw): case(f'near: {name}', 'POST', f'{V}/_search', {'size': 12, '_source': False, 'track_total_hits': True, **body}, get, **kw)
at = [0.2, -0.5, 0.9, 0.1]
def knn(field='v', v=at, k=12, **o): return {'field': field, 'query_vector': v, 'k': k, 'num_candidates': 150, **o}
red, a = {'match': {'word': 'red'}}, {'term': {'kind': 'a'}}
for f, v in (('v', at), ('l', at), ('d', [0.5, 0.5, 0.5, 0.5]), ('p', at), ('b', [1, -100, 27, 5]), ('bl', [1, -3, 2, 5]), ('bd', [1, -100, 27, 5]), ('bits', [17, -5]), ('h', at)):
    near(f'knn on {f}', {'knn': knn(f, v)}); near(f'every {f}', {'query': {'dense_vector': {'field': f, 'query_vector': v}}})
for like in ('cosine', 'dot_product', 'l2_norm', 'max_inner_product'): near(f'by {like}', {'query': {'dense_vector': {'field': 'x', 'query_vector': at, 'similarity_function': like}}})
near('knn, as a query', {'query': {'knn': knn(boost=2.5, _name='it')}}); near('knn, as a query, only a field and a vector', {'query': {'knn': {'field': 'v', 'query_vector': at}}, 'size': 7}); near('knn, as a query on a flat field', {'query': {'knn': {'field': 'l', 'query_vector': at}}, 'size': 7})
near('knn, as text', {'knn': knn('l', 'PoAAAL8AAAA/gAAAPgAAAA==')}); near('knn, as hex', {'knn': knn('b', '019c1b05')})
near('knn with a filter', {'knn': knn(filter=a)}); near('knn with filters', {'knn': knn(filter=[red, {'range': {'n': {'lt': 99}}}])}); near('knn, as a query with a filter', {'query': {'knn': knn(filter={'bool': {'must_not': [a]}})}})
near('knn that few are near enough for', {'knn': knn(similarity=0.8)}); near('knn, l2_norm that few are near enough for', {'knn': knn('l', similarity=3.0)}); near('knn, bits that few are near enough for', {'knn': knn('bits', [17, -5], similarity=6)})
near('knn with words', {'query': red, 'knn': knn(k=20, boost=0.7)}); near('knn, two of them', {'query': red, 'knn': [knn(k=5, boost=2), knn('l', k=9, _name='l')]}); near('knn in a bool', {'query': {'bool': {'must': [red], 'should': [{'knn': knn(k=30)}], 'filter': [{'knn': knn('l', k=60)}]}}})
near('knn, sorted', {'knn': knn(k=30), 'sort': [{'n': 'desc'}], 'track_scores': True}); near('knn with post_filter', {'knn': knn(k=30), 'post_filter': a}); near('knn, min_score', {'query': red, 'knn': knn(), 'min_score': 1.4}); near('knn, pages', {'knn': knn(k=20), 'from': 15, 'size': 9})
# With [inner_hits] Elasticsearch shows any record with the same kind, whether it was found or not.
near('knn, collapse', {'knn': knn(k=50), 'collapse': {'field': 'kind'}}); near('knn, rescore', {'query': red, 'rescore': {'window_size': 40, 'query': {'rescore_query': {'knn': knn(k=40)}, 'rescore_query_weight': 3}}})
near('knn, aggregations', {'knn': knn(k=40), 'size': 0, 'aggs': {'kinds': {'terms': {'field': 'kind'}, 'aggs': {'n': {'avg': {'field': 'n'}}}}, 'near': {'filter': {'knn': knn('l', k=25)}, 'aggs': {'n': {'stats': {'field': 'n'}}}}}}, aggs)
near('knn on a field that is not there', {'knn': knn('nope')}); near('knn, k over num_candidates', {'knn': knn(k=151)}); near('knn, k of 0', {'knn': knn(k=0)}); near('knn, too many candidates', {'knn': knn(num_candidates=10001)}); near('knn, too few numbers', {'knn': knn(v=[1, 2])}); near('knn on words', {'knn': knn('word')}); near('knn on what is not indexed', {'knn': knn('x')})
near('knn, no size', {'knn': knn(v=[0, 0, 0, 0])}); near('knn, bytes too large', {'knn': knn('b', [1, 2, 3, 128])}); near('knn, bytes with decimals', {'knn': knn('b', [1, 2, 3, 1.5])}); near('knn, unknown option', {'knn': knn(nope=1)}); near('knn, no vector', {'knn': {'field': 'v'}}); near('knn, unit vectors only', {'knn': knn('d')})
near('knn, models', {'knn': {'field': 'v', 'k': 5, 'num_candidates': 9, 'query_vector_builder': {'text_embedding': {'model_id': 'm', 'model_text': 'red'}}}}, supported=False)
def part_near(**o): return knn('parts.v', [0.3, -0.4], **o)
near('nested knn', {'knn': part_near()}); near('nested knn, inner_hits', {'knn': part_near(inner_hits={'size': 2, '_source': False, 'fields': ['parts.kind']})}); near('nested knn, about the objects', {'knn': part_near(filter={'term': {'parts.kind': 'a'}}, inner_hits={'_source': False})})
near('nested knn, about the records', {'knn': part_near(filter=red)}); near('nested knn, about both', {'knn': part_near(filter=[red, {'range': {'parts.m': {'gte': 5}}}])}); near('nested knn, as a query', {'query': {'nested': {'path': 'parts', 'query': {'knn': part_near()}, 'score_mode': 'max', 'inner_hits': {'_source': False}}}})
near('nested dense_vector', {'query': {'nested': {'path': 'parts', 'query': {'dense_vector': {'field': 'parts.v', 'query_vector': [0.3, -0.4]}}, 'score_mode': 'avg'}}})
near('sparse_vector', {'query': {'sparse_vector': {'field': 's', 'query_vector': {'red': 1.5, 'dot.ted': 0.3, 'nope': 2}, 'boost': 2}}}); near('sparse_vector and words', {'query': {'bool': {'should': [red, {'sparse_vector': {'field': 's', 'query_vector': {'blue': 0.7}}}]}}}); near('a token of a sparse_vector', {'query': {'term': {'s': {'value': 'blue'}}}})
for how in ({}, {'saturation': {'pivot': 40}}, {'saturation': {}}, {'log': {'scaling_factor': 3}}, {'sigmoid': {'pivot': 50, 'exponent': 0.7}}, {'linear': {}}): near(f'rank_feature {json.dumps(how)}', {'query': {'rank_feature': {'field': 'rank', **how}}})
near('rank_feature, less is better', {'query': {'rank_feature': {'field': 'low', 'saturation': {'pivot': 9}}}}); near('rank_feature, less is better, log', {'query': {'rank_feature': {'field': 'low', 'log': {'scaling_factor': 3}}}}); near('rank_features', {'query': {'rank_feature': {'field': 'topics.art', 'boost': 3}}})
near('rank_feature beside words', {'query': {'bool': {'must': [red], 'should': [{'rank_feature': {'field': 'rank', 'boost': 0.4}}]}}}); near('distance_feature', {'query': {'distance_feature': {'field': 'n', 'origin': 50, 'pivot': '9'}}})
for f in ('v', 'bits', 's', 'rank', 'topics', 'parts.v'): near(f'exists {f}', {'query': {'exists': {'field': f}}}); near(f'term on {f}', {'query': {'term': {f: 1}}}); near(f'terms of {f}', {'size': 0, 'aggs': {'x': {'terms': {'field': f}}}}, aggs); near(f'sorted by {f}', {'sort': [f]})
case('near: mapping of fields', 'GET', f'{V}/_field_caps?fields=v,x,bits,s,rank,topics', None, lambda r: r['fields'])
# What a record shows of its vectors. (Elasticsearch keeps the weights of a sparse_vector in fewer digits, and shows those.)
few = {'query': {'terms': {'n': [3, 4, 5]}}, 'sort': ['n']}
def shows(name, body, **kw): case(f'near: {name}', 'POST', f'{V}/_search', {**few, **body}, lambda r: [{'_source': {k: v for k, v in h.get('_source', {}).items() if k != 's'}, 'fields': h.get('fields')} for h in r['hits']['hits']], **kw)
shows('what a record shows', {}); shows('with its vectors', {'_source': {'exclude_vectors': False}}); shows('one vector', {'_source': ['v', 'n', 'parts.v']}); shows('one of them, as includes', {'_source': {'includes': ['v'], 'exclude_vectors': True}}); shows('all but', {'_source': {'excludes': ['v', 'topics'], 'exclude_vectors': False}})
shows('fields', {'fields': ['v', 'b', 'bits', 'h', 'x', 'parts.v', 'rank', 'topics'], '_source': False}); shows('docvalue_fields', {'docvalue_fields': ['v', 'b', 'bits', 'x', {'field': 'l', 'format': 'binary'}], '_source': False})
case('near: a record', 'GET', f'{V}/_doc/3', None, lambda r: sorted(r['_source'])); case('near: a record with its vectors', 'GET', f'{V}/_doc/3?_source_exclude_vectors=false', None, lambda r: {k: v for k, v in r['_source'].items() if k != 's'})
# Records that can't be, and those that change.
for name, d in {'too few numbers': {'v': [1, 2]}, 'too many': {'v': [1, 2, 3, 4, 5]}, 'text': {'v': 'red'}, 'an object': {'v': {'a': 1}}, 'no size': {'v': [0, 0, 0, 0]}, 'two of them': {'v': [[1, 2, 3, 4], [1, 2, 3, 4]]}, 'not of length 1': {'d': [1, 1, 1, 1]}, 'a byte too large': {'b': [1, 2, 3, 200]}, 'a byte with decimals': {'b': [1, 2, 3, 0.5]},
                'a negative weight': {'s': {'a': -1}}, 'weights in a list': {'s': [1]}, 'a rank of 0': {'rank': 0}, 'two ranks': {'rank': [1, 2]}, 'a rank that is text': {'rank': 'x'}, 'topics that are text': {'topics': {'a': 'x'}}}.items(): case(f'near: {name}', 'PUT', f'{V}/_doc/bad', d)
case('near: a list of a list, of one', 'PUT', f'{V}/_doc/one?refresh=true', {'n': 1000, 'v': None, 'l': 'QKAAAEDAAABA4AAAQQAAAA=='}, written)
# The vector of another record, and ways to put searches inside each other.
def theirs(id='7', path='v', index='near'): return {'lookup': {'index': index, 'id': id, 'path': path}}
def like(**o): return {'field': 'v', 'query_vector_builder': theirs(**o), 'k': 9, 'num_candidates': 150}
near('like another', {'knn': like()}); near('like another, as a query', {'query': {'knn': like(id='8')}}); near('like one that is not there', {'knn': like(id='nope')}); near('like a field that is not there', {'knn': like(path='nope')}); near('like one of an index that is not there', {'knn': like(index='nope')})
standard = {'standard': {'query': red}}
nearest = {'knn': knn(k=15)}
near('retriever standard', {'retriever': {'standard': {'query': red, 'filter': a, 'min_score': 0.3, '_name': 'it'}}}); near('retriever standard, sorted', {'retriever': {'standard': {'query': red, 'sort': [{'n': 'desc'}], 'search_after': [90]}}}); near('retriever standard, collapse', {'retriever': {'standard': {'query': red, 'collapse': {'field': 'kind'}}}})
near('retriever knn', {'retriever': nearest}); near('retriever knn, aggregations', {'retriever': nearest, 'aggs': {'x': {'terms': {'field': 'kind'}}}}, lambda r: [whole(r), aggs(r)])
near('retriever rescorer', {'retriever': {'rescorer': {'retriever': standard, 'rescore': {'window_size': 20, 'query': {'rescore_query': {'knn': knn(k=30)}, 'query_weight': 0.5}}}}}); near('retriever rescorer over knn', {'retriever': {'rescorer': {'retriever': nearest, 'rescore': {'window_size': 12, 'query': {'rescore_query': red}}}}, 'aggs': {'x': {'terms': {'field': 'kind'}}}}, lambda r: [whole(r), aggs(r)])
near('retriever rescorer, too large a size', {'retriever': {'rescorer': {'retriever': standard, 'rescore': {'window_size': 5, 'query': {'rescore_query': a}}}}, 'size': 6})
near('retriever pinned', {'retriever': {'pinned': {'ids': ['3', '99', 'nope', '8'], 'retriever': standard}}, 'size': 9}); near('retriever pinned over knn', {'retriever': {'pinned': {'docs': [{'_index': 'near', '_id': '14'}], 'retriever': nearest}}, 'size': 9, 'from': 1}); near('query pinned', {'query': {'pinned': {'ids': ['3', '99', '8'], 'organic': red}}})
near('retriever and a query', {'retriever': standard, 'query': red}); near('retriever, unknown', {'retriever': {'nope': {}}}); near('retriever, unknown option', {'retriever': {'standard': {'nope': 1}}}); near('retriever knn without k', {'retriever': {'knn': {'field': 'v', 'query_vector': at, 'num_candidates': 9}}})
# The names of what matched, inside a retriever and inside a list; scores in a list; and how many a `knn` gets that doesn't say it.
called = lambda k: {'match': {'word': {'query': 'red', '_name': 'own'}}} if k == 'match' else {'term': {'kind': {'value': 'a', '_name': 'own'}}} if k == 'term' else {'knn': knn(k=30, _name='own')}
for k in ('match', 'term', 'knn'):
    for name, more in {'': {}, ', with a filter': {'filter': a}, ', with a name': {'_name': 'it'}, ', with both': {'filter': a, '_name': 'it'}}.items():
        one = {'standard': {'query': called(k), **more}}; near(f'name of {k} in a retriever{name}', {'retriever': one}); near(f'name of {k} in a list{name}', {'retriever': {'pinned': {'ids': ['3'], 'retriever': one, 'rank_window_size': 20}}})
def listed(r, size=12, **o): return {'rescorer': {'retriever': r, 'rescore': {'window_size': size, 'query': {'rescore_query': {'term': {'kind': 'zz'}}}}, **o}}
def pinned(r, **o): return {'pinned': {'ids': ['3', '4'], 'retriever': r, 'rank_window_size': 12, **o}}
for name, r in {'only a filter': {'standard': {'filter': a}}, 'two filters': {'standard': {'filter': [a, red]}}, 'only a min_score': {'standard': {'min_score': 0.5}}, 'nothing': {'standard': {}}, 'a filter as a query': {'standard': {'query': {'bool': {'filter': a}}}}, 'nearest': {'standard': {'query': {'knn': {'field': 'v', 'query_vector': at, 'num_candidates': 150}}}}}.items():
    near(f'pinned over {name}', {'retriever': pinned(r), 'size': 5}); near(f'rescorer over {name}', {'retriever': listed(r), 'size': 3}); near(f'rescorer over {name}, second page', {'retriever': listed(r), 'from': 2})
near('a list and a post_filter with inner_hits', {'retriever': listed({'standard': {'query': {'nested': {'path': 'parts', 'query': {'exists': {'field': 'parts.v'}}, 'inner_hits': {'_source': False}}}}}), 'post_filter': a, 'size': 3})
near('pinned, multiplied', {'retriever': {'rescorer': {'retriever': pinned(standard), 'rescore': {'window_size': 9, 'query': {'rescore_query': {'match_all': {}}, 'query_weight': 9, 'score_mode': 'multiply'}}}}})
case('knn with a search_type', 'POST', f'{V}/_search?search_type=query_then_fetch', {'knn': knn()}); case('no such search_type', 'POST', f'{V}/_search?search_type=nope', {})
for f, v in {'v': '010203fe', 'l': '0102', 'b': '010203fe', 'h': '01020304', 'x': '010203fe'}.items(): near(f'knn, {f} in pairs of letters', {'knn': knn(f, v)})
for f in ('v', 'l', 'p', 'h', 'x'): case(f'near: too long a vector for {f}', 'PUT', f'{V}/_doc/bad', {f: [3e19, 1, 1, 1]})
# Now that some records change. (Elasticsearch counts the old ones for the scores of words until they're cleaned up.)
case('near: change something else', 'POST', f'{V}/_update/3?refresh=true', {'doc': {'kind': 'z'}}, written); near('it still has its vector', {'knn': knn(filter={'term': {'kind': 'z'}}), 'fields': ['v']}); case('near: change the vector', 'POST', f'{V}/_update/3?refresh=true', {'doc': {'v': at}}, written); near('it is the nearest now', {'knn': knn(k=1), 'fields': ['v']})
case('near: change those with a word', 'POST', f'{V}/_update_by_query?refresh=true', {'query': red}, lambda r: [r['updated'], r['failures']]); near('they still have their vectors', {'knn': knn(k=30)})
for name, q in {'force merge': 'max_num_segments=1', 'force merge, only deleted': 'only_expunge_deletes=true', 'force merge, both': 'only_expunge_deletes=true&max_num_segments=1', 'force merge, not a number': 'max_num_segments=x', 'force merge, as it likes': ''}.items(): case(name, 'POST', f'{V}/_forcemerge?{q}', None, lambda r: r['_shards']['failed'])
near('after a force merge', {'knn': knn(k=30)}); near('after a force merge, words', {'query': red}, total); case('force merge of an index that is not there', 'POST', '/nope/_forcemerge')
# An index of its own for ways to define them.
D = '/type-dense'
def defined(name, **f): case(f'index: dense_vector, {name}', 'PUT', D, {'mappings': {'properties': {'f': {'type': 'dense_vector', **f}}}}); case(f'index: dense_vector, {name}, shown', 'GET', f'{D}/_mapping', None, lambda r: r['type-dense']['mappings']); case(f'index: dense_vector, {name}, gone', 'DELETE', D)
defined('alone'); defined('dims', dims=3); defined('many dims', dims=768); defined('bytes', dims=3, element_type='byte'); defined('bits', dims=16, element_type='bit'); defined('bits, not whole bytes', dims=7, element_type='bit'); defined('too many dims', dims=4097); defined('no such similarity', dims=3, similarity='nope'); defined('no such element_type', dims=3, element_type='nope'); defined('not indexed', dims=3, index=False)
defined('not indexed, with a similarity', dims=3, index=False, similarity='cosine'); defined('hnsw', dims=3, index_options={'type': 'hnsw', 'm': 5}); defined('merged there', dims=3, index_options={'type': 'hnsw', 'on_disk_merge': True}); defined('merged there, not a boolean', dims=3, index_options={'type': 'flat', 'on_disk_merge': 'x'}); defined('flat with m', dims=3, index_options={'type': 'flat', 'm': 5}); defined('no such index_options', dims=3, index_options={'type': 'nope'}); defined('bbq_disk', dims=128, index_options={'type': 'bbq_disk'}); defined('unknown option', dims=3, nope=1)
case('index: dense_vector found by itself', 'PUT', f'{D}/_doc/1', {'v': [0.5] * 128, 'few': [0.5] * 127, 'whole': [1] * 128}, written); case('index: dense_vector found by itself, shown', 'GET', f'{D}/_mapping', None, lambda r: r['type-dense']['mappings'])
case('index: dims cannot change', 'PUT', f'{D}/_mapping', {'properties': {'v': {'type': 'dense_vector', 'dims': 5}}}); case('index: more vectors', 'PUT', f'{D}/_mapping', {'properties': {'w': {'type': 'dense_vector'}}}); case('doc: the first says how long they are', 'PUT', f'{D}/_doc/2', {'w': [1, 2, 3]}, written); case('doc: the next has to be as long', 'PUT', f'{D}/_doc/3', {'w': [1, 2]}); case('index: how long they are', 'GET', f'{D}/_mapping/field/w', None, lambda r: r['type-dense']['mappings']['w']['mapping'])
# A vector as text is a single value, so it can be copied to other fields.
case('index: dense_vector, to try others', 'DELETE', D); case('index: dense_vector with copy_to', 'PUT', D, {'mappings': {'properties': {'a': {'type': 'dense_vector', 'dims': 3, 'copy_to': ['b', 'o.b']}, 'b': {'type': 'dense_vector', 'dims': 3}, 'o': {'properties': {'b': {'type': 'dense_vector', 'dims': 3}}}, 'bits': {'type': 'dense_vector', 'element_type': 'bit', 'dims': 24}}}})
for what, d in (('text', {'a': 'P4AAAEAAAABAQAAA', 'o': {'x': 1}}), ('twice', {'a': 'P4AAAEAAAABAQAAA', 'b': 'QIAAAECgAABAwAAA'}), ('a list', {'a': [1, 2, 3]}), ('text for bits', {'bits': 'Af4D'}), ('letters for bits', {'bits': '01fe03'}), ('too few bits', {'bits': '01'})): case(f'doc: a vector that is copied, {what}', 'PUT', f'{D}/_doc/{what.replace(" ", "-")}?refresh=true', d, written)
case('vectors that were copied', 'POST', f'{D}/_search', {'query': {'ids': {'values': ['text', 'text-for-bits', 'letters-for-bits']}}, 'sort': ['_doc'], 'fields': ['*'], '_source': {'exclude_vectors': False}}, lambda r: sorted(([h['_id'], h['_source'], h.get('fields')] for h in r['hits']['hits']), key=lambda h: h[0]))
case('vectors that were copied, near', 'POST', f'{D}/_search', {'knn': {'field': 'o.b', 'query_vector': [1, 2, 3], 'k': 3}}, lambda r: [h['_id'] for h in r['hits']['hits']]); case('vectors that were copied, in the record', 'GET', f'{D}/_doc/text?_source_exclude_vectors=false', None, lambda r: r['_source']); case('vectors that were copied, changed', 'POST', f'{D}/_update/text', {'doc': {'y': 1}})

# ---- scripts, runtime fields, date formats --------------------------------------------------------------------------------
R = '/rides'
case('index: rides', 'PUT', R, {'mappings': {'properties': {
    'n': {'type': 'integer'}, 'km': {'type': 'double'}, 'minutes': {'type': 'integer'}, 'fare': {'type': 'scaled_float', 'scaling_factor': 100}, 'city': {'type': 'keyword'}, 'tags': {'type': 'keyword'}, 'at': {'type': 'date'},
    'note': {'type': 'text'}, 'paid': {'type': 'boolean'}, 'where': {'type': 'geo_point'}, 'from': {'type': 'ip'}, 'need': {'type': 'integer'}, 'stops': {'type': 'nested', 'properties': {'name': {'type': 'keyword'}, 'wait': {'type': 'integer'}}}},
    'runtime': {'speed': {'type': 'double', 'script': "if (doc['minutes'].size() > 0 && doc['km'].size() > 0) emit(doc['km'].value / doc['minutes'].value * 60)"}, 'weekday': {'type': 'keyword', 'script': {'source': "emit(doc['at'].value.dayOfWeekEnum.getDisplayName(TextStyle.FULL, Locale.ENGLISH))"}}}}})
def rides(n=200):
    r = random.Random(12)
    for i in range(n):
        d = {'n': i, 'km': round(r.uniform(0.5, 40), 2), 'minutes': r.randint(2, 90), 'fare': round(r.uniform(3, 80), 2), 'city': r.choice(['Oslo', 'Rome', 'Lima', 'Pune']), 'tags': r.sample(['night', 'pool', 'airport', 'pet'], r.randint(0, 3)),
             'at': f'2025-{r.randint(1, 12):02}-{r.randint(1, 28):02}T{r.randint(0, 23):02}:{r.randint(0, 59):02}:{r.randint(0, 59):02}Z', 'note': ' '.join(r.choices('slow fast clean loud calm driver'.split(), k=r.randint(1, 6))), 'paid': r.random() < 0.7,
             'where': {'lat': round(r.uniform(-60, 60), 3), 'lon': round(r.uniform(-170, 170), 3)}, 'from': f'10.0.{r.randint(0, 3)}.{r.randint(1, 250)}', 'need': r.randint(1, 3), 'stops': [{'name': r.choice('abcd'), 'wait': r.randint(0, 20)} for _ in range(r.randint(0, 3))]}
        for k in r.sample(['km', 'minutes', 'fare', 'where', 'note', 'paid'], r.choice([0, 0, 0, 2])): d.pop(k)
        yield d
case('doc: rides', 'POST', f'{R}/_bulk?refresh=true', lines(*(x for d in rides() for x in ({'index': {'_id': str(d['n'])}}, d))), bulk, NDJSON)
def ride(name, body, get=whole, **kw): case(f'rides: {name}', 'POST', f'{R}/_search', {'size': 15, '_source': False, 'track_total_hits': True, **body}, get, **kw)
def made(name, source, **o): return {name: {'type': o.pop('type', 'long'), 'script': {'source': source, **o}}}
loud = {'match': {'note': 'loud driver'}}
per_km = "doc['fare'].size() == 0 || doc['km'].size() == 0 ? 0 : doc['fare'].value / doc['km'].value"
for name, source in {'a field': "doc['need'].value", 'the score': "_score * params.f + Math.log(2 + doc['n'].value)", 'a loop': "double t = 0; for (int i = 0; i < doc['tags'].length; ++i) { t += doc['tags'][i].length() } return t", 'a condition': per_km,
                     'a function': "double half(double x) { return x / 2 } return half(doc['need'].value)", 'a date': "doc['at'].value.getHour() + doc['at'].value.dayOfYear / 1000.0", 'text of a tag': "doc['tags'].contains('pet') ? 2 : 1", 'places': "doc['where'].size() == 0 ? 0 : 1000 / (1 + doc['where'].arcDistance(10, 20) / 1000)",
                     'saturation': "saturation(doc['need'].value, 2)", 'sigmoid': "sigmoid(doc['need'].value, 2, 1.5)", 'a random number': "randomScore(7, 'n') + 0", 'decay': "decayNumericLinear(50, 40, 5, 0.5, doc['n'].value)", 'too low': "-1", 'wrong': "doc['nope'].value", 'a mistake': "doc['need'].value +"}.items():
    ride(f'script_score, {name}', {'query': {'script_score': {'query': loud, 'script': {'source': source, 'params': {'f': 3}}}}}); ride(f'function_score, script, {name}', {'query': {'function_score': {'query': loud, 'script_score': {'script': {'source': source, 'params': {'f': 3}}}, 'boost_mode': 'sum'}}})
ride('script_score, a script that is only text', {'query': {'script_score': {'query': loud, 'script': "doc['need'].value"}}}); ride('script_score, min_score', {'query': {'script_score': {'query': loud, 'script': {'source': "doc['need'].value"}, 'min_score': 2}}})
for name, source in {'a comparison': "doc['fare'].size() > 0 && doc['fare'].value > params.m", 'words': "doc['city'].value.startsWith('P') || doc['tags'].size() == 3", 'dates': "doc['at'].value.isAfter(ZonedDateTime.parse('2025-06-01T00:00:00Z'))", 'a list': "def l = new ArrayList(doc['tags']); l.removeIf(t -> t.length() > 4); return l.size() == 1",
                     'maps': "Map m = ['Oslo': 1, 'Rome': 2]; m.getOrDefault(doc['city'].value, 0) == 2", 'a stream': "doc['tags'].stream().filter(t -> t.contains('p')).count() == 2", 'a regular expression': "doc['city'].value ==~ /[LR].*/", 'fields': "field('need').get(0) == 3 && $('km', 0) > 20", 'not a boolean': "doc['n'].value"}.items():
    ride(f'script query, {name}', {'query': {'bool': {'filter': {'script': {'script': {'source': source, 'params': {'m': 60}}}}}}, 'sort': ['n']})
ride('script_fields', {'query': {'range': {'n': {'lt': 9}}}, 'sort': ['n'], 'script_fields': {'price': {'script': {'source': per_km}}, 'tags': {'script': "doc['tags']"}, 'from_record': {'script': "params._source.stops.size()"}, 'day': {'script': "doc['at'].value.toLocalDate()"}, 'map': {'script': "['a': doc['n'].value, 'b': [1, 2.5, null]]"}, 'lost': {'script': "doc['nope'].value", 'ignore_failure': True}}})
ride('sort by a script', {'sort': [{'_script': {'type': 'number', 'script': per_km, 'order': 'desc'}}, 'n']}); ride('sort by a script, text', {'sort': [{'_script': {'type': 'string', 'script': "doc['city'].value + doc['need'].value"}}, 'n']})
for how in ('field', 'script'): ride(f'terms_set, {how}', {'query': {'terms_set': {'tags': {'terms': ['night', 'pool', 'airport'], **({'minimum_should_match_field': 'need'} if how == 'field' else {'minimum_should_match_script': {'source': "doc['need'].size() == 0 ? 1 : Math.min(params.num_terms, doc['need'].value)"}})}}}})
ride('rescore with a script', {'query': loud, 'rescore': {'window_size': 30, 'query': {'rescore_query': {'script_score': {'query': {'match_all': {}}, 'script': {'source': "doc['need'].value"}}}, 'query_weight': 0.5}}})
ride('a script within nested', {'query': {'nested': {'path': 'stops', 'query': {'bool': {'filter': {'script': {'script': "doc['stops.wait'].value > 15"}}}}}}, 'sort': ['n']}); ride('script_score within nested', {'query': {'nested': {'path': 'stops', 'score_mode': 'sum', 'query': {'script_score': {'query': {'match_all': {}}, 'script': {'source': "doc['stops.wait'].value"}}}}}})
def rided(name, a, q=None, **more): ride(f'aggregation, {name}', {'size': 0, 'query': q or {'match_all': {}}, 'aggs': a, **more}, aggs)
for k in ('sum', 'max', 'stats', 'cardinality', 'percentiles', 'value_count'): rided(f'{k} of a script', {'x': {k: {'script': per_km}}})
rided('terms of a script', {'x': {'terms': {'script': "doc['city'].value + ' ' + doc['need'].value", 'size': 20}, 'aggs': {'s': {'sum': {'field': 'km'}}}}}); rided('a field and a script', {'x': {'sum': {'field': 'need', 'script': '_value * 2'}}}); rided('histogram of a script', {'x': {'histogram': {'script': per_km, 'interval': 5}}}); rided('date_histogram of a script', {'x': {'date_histogram': {'script': "doc['at'].value.plusDays(3)", 'calendar_interval': 'quarter'}}})
rided('scripted_metric', {'c': {'terms': {'field': 'city'}, 'aggs': {'x': {'scripted_metric': {'init_script': 'state.v = []', 'map_script': "if (doc['fare'].size() > 0) state.v.add(doc['fare'].value * params.f)", 'combine_script': 'double t = 0; for (v in state.v) { t += v } return t', 'reduce_script': 'double t = 0; for (v in states) { t += v } return Math.round(t)', 'params': {'f': 2}}}}}})
by_city = {'terms': {'field': 'city'}, 'aggs': {'s': {'sum': {'field': 'fare'}}, 'k': {'sum': {'field': 'km'}}, 'r': {'bucket_script': {'buckets_path': {'a': 's', 'b': 'k'}, 'script': 'params.a / params.b', 'format': '0.000'}}, 'only': {'bucket_selector': {'buckets_path': {'n': '_count'}, 'script': 'params.n > 40'}}}}
rided('bucket_script and bucket_selector', {'x': by_city})
for f in ('max', 'min', 'sum', 'stdDev', 'unweightedAvg', 'linearWeightedAvg'): rided(f'moving_fn, {f}', {'x': {'date_histogram': {'field': 'at', 'calendar_interval': 'month'}, 'aggs': {'s': {'sum': {'field': 'fare'}}, 'm': {'moving_fn': {'buckets_path': 's', 'window': 3, 'script': f'MovingFunctions.{f}(values{", MovingFunctions.unweightedAvg(values)" if f == "stdDev" else ""})'}}}}})
case('script: PUT', 'PUT', '/_scripts/compat-half', {'script': {'lang': 'painless', 'source': "doc['need'].value * params.f"}}, whole); case('script: GET', 'GET', '/_scripts/compat-half', None, whole)
ride('a stored script', {'query': {'script_score': {'query': loud, 'script': {'id': 'compat-half', 'params': {'f': 0.5}}}}}); case('script: DELETE', 'DELETE', '/_scripts/compat-half', None, whole); ride('a stored script that is gone', {'query': {'script_score': {'query': loud, 'script': {'id': 'compat-half'}}}})
for name, body in {'a value': {'script': {'source': 'params.a.stream().mapToInt(x -> x).sum()', 'params': {'a': [1, 2, 3]}}}, 'a filter': {'script': "doc['n'].value > 2", 'context': 'filter', 'context_setup': {'index': 'rides', 'document': {'n': 3}}}, 'a runtime field': {'script': "emit(doc['at'].value.year)", 'context': 'long_field', 'context_setup': {'index': 'rides', 'document': {'at': '2024-02-03'}}},
                   'dates': {'script': "ZonedDateTime.parse('2024-02-29T10:00:00+02:00').plusYears(1).withZoneSameInstant(ZoneId.of('America/New_York')).format(DateTimeFormatter.ofPattern('EEEE d MMMM yyyy HH:mm XXX', Locale.ENGLISH))"}, 'short names': {'script': "LocalDate.parse('2024-02-29').format(DateTimeFormatter.ofPattern('EEEE MMMM', Locale.ROOT))"}, 'text': {'script': "['a,b;c'.splitOnToken(',').length, 'Hello'.replaceAll(/l+/, m -> m.group().toUpperCase())]"}, 'numbers': {'script': "[7 / 2, 7 % 3, 7.0 / 2, 1L << 40, (int) 3.9, Integer.MAX_VALUE + 1, 0.1 + 0.2, 5 >>> 1]"}}.items(): case(f'script: _execute, {name}', 'POST', '/_scripts/painless/_execute', {**body, 'script': body['script'] if isinstance(body['script'], dict) else {'source': body['script']}}, whole)
# Fields that a script makes, in the mapping and in a request.
soon = made('cost', "emit(Math.round(" + per_km.replace('? 0 :', '? 0.0 :') + "))"); word = made('mood', "for (w in ['slow', 'loud']) { if (params._source.note != null && params._source.note.contains(w)) emit(w); }", type='keyword'); day = made('day', "emit(doc['at'].value.truncatedTo(ChronoUnit.DAYS).toInstant().toEpochMilli())", type='date'); spot = made('spot', "if (doc['where'].size() > 0) emit(doc['where'].value.lat / 2, doc['where'].value.lon)", type='geo_point'); net = made('net', "emit(doc['from'].value.replace('10.0', '10.9'))", type='ip')
def running(name, q, scripts, **more): ride(f'runtime field, {name}', {'query': q, 'runtime_mappings': {k: v for f in scripts for k, v in f.items()}, 'sort': ['n'], **more})
for name, q in {'term': {'term': {'speed': 0}}, 'range': {'range': {'speed': {'gte': 20, 'lt': 25}}}, 'exists': {'exists': {'field': 'speed'}}, 'weekday': {'term': {'weekday': 'Sunday'}}, 'wildcard': {'wildcard': {'weekday': 'T*day'}}, 'query_string': {'query_string': {'query': 'weekday:(Monday OR Friday) AND speed:>10'}}}.items(): running(name, q, [])
for name, q, f in [('long', {'terms': {'cost': [1, 2]}}, soon), ('keyword', {'bool': {'must': [{'term': {'mood': 'slow'}}, {'term': {'mood': 'loud'}}]}}, word), ('fuzzy', {'fuzzy': {'mood': 'slaw'}}, word), ('date', {'range': {'day': {'gte': '2025-03-01', 'lte': '2025-03-10'}}}, day), ('a day', {'term': {'day': '2025-03-04'}}, day), ('place', {'geo_distance': {'distance': '3000km', 'spot': [10, 10]}}, spot), ('box', {'geo_bounding_box': {'spot': {'top_left': [0, 20], 'bottom_right': [60, 0]}}}, spot), ('address', {'term': {'net': '10.9.1.0/24'}}, net)]: running(name, q, [f], fields=[next(iter(f))])
running('in the place of a real one', {'term': {'city': 'x'}}, [made('city', "emit('x')", type='keyword')], fields=['city']); running('from the record', {'exists': {'field': 'note'}}, [{'note.keyword': {'type': 'keyword'}, 'need': {'type': 'keyword'}}], fields=['need'], size=3); running('composite', {'exists': {'field': 'p.a'}}, [{'p': {'type': 'composite', 'script': "emit(['a': doc['need'].value, 'b': 'x'])", 'fields': {'a': {'type': 'long'}, 'b': {'type': 'keyword'}}}}], fields=['p.*'], size=3)
running('shown', {'range': {'n': {'lt': 6}}}, [soon, word, day, spot, net], fields=['mood', 'spot', 'net', {'field': 'day', 'format': 'EEEE yyyy-MM-dd'}, {'field': 'cost', 'format': '0.00'}], docvalue_fields=['speed', 'weekday']); running('sorted', {'range': {'n': {'lt': 60}}}, [soon], sort=[{'cost': 'desc'}, {'speed': {'order': 'asc', 'missing': '_first'}}]); running('that fails', {'range': {'lost': {'gte': 1}}}, [made('lost', "emit(doc['km'].value.length())")]); running('of a type that is not there', {'match_all': {}}, [made('lost', 'emit(1)', type='nope')])
running('a score from it', {'function_score': {'query': {'range': {'n': {'lt': 60}}}, 'field_value_factor': {'field': 'cost', 'missing': 1}}}, [soon], sort=['_score', 'n'])
for name, a in {'terms': {'terms': {'field': 'mood'}, 'aggs': {'a': {'avg': {'field': 'cost'}}}}, 'stats': {'stats': {'field': 'speed'}}, 'histogram': {'histogram': {'field': 'cost', 'interval': 10}}, 'date_histogram': {'date_histogram': {'field': 'day', 'calendar_interval': 'month', 'format': 'MMMM'}}, 'range': {'range': {'field': 'cost', 'ranges': [{'to': 2}, {'from': 2, 'to': 9}, {'from': 9}]}}, 'cardinality': {'cardinality': {'field': 'net'}}, 'composite': {'composite': {'size': 20, 'sources': [{'m': {'terms': {'field': 'mood'}}}, {'w': {'terms': {'field': 'weekday'}}}]}}, 'missing': {'missing': {'field': 'mood'}}, 'tiles': {'geotile_grid': {'field': 'spot', 'precision': 1}}, 'top_metrics': {'top_metrics': {'metrics': [{'field': 'cost'}], 'sort': {'day': 'desc'}}}, 'terms, also those with none': {'terms': {'field': 'mood', 'min_doc_count': 0, 'order': {'_key': 'asc'}}}}.items(): rided(f'a runtime field, {name}', {'x': a}, {'range': {'n': {'lt': 5 if 'none' in name else 150}}}, runtime_mappings={**soon, **word, **day, **spot, **net})
case('rides: _field_caps of runtime fields', 'POST', f'{R}/_field_caps?fields=speed,cost,city', {'runtime_mappings': {**soon, **made('city', 'emit(1)')}}, lambda r: r['fields'])
# Changing records with scripts.
def change(name, body, id='1', more=''): case(f'rides: _update, {name}', 'POST', f'{R}/_update/{id}{more}', body, written)
change('a field and a list', {'script': {'source': "ctx._source.need += params.by; ctx._source.tags.add('x'); ctx._source.remove('note')", 'params': {'by': 4}}}); change('nothing', {'script': "ctx.op = 'none'"}); change('upsert', {'script': 'ctx._source.n = -1', 'upsert': {'n': 500, 'at': '2025-01-01'}}, 'new'); change('scripted_upsert', {'script': 'ctx._source.n = 501; ctx._source.at = "2025-01-01"', 'scripted_upsert': True, 'upsert': {}}, 'new2'); change('gone', {'script': "ctx.op = 'delete'"}, 'new')
case('rides: _bulk with a script', 'POST', f'{R}/_bulk?refresh=true', lines({'update': {'_id': '2'}}, {'script': {'source': 'ctx._source.need = 7'}}, {'update': {'_id': '3'}}, {'script': {'source': 'ctx._source.need = ctx._source.nope.a'}}), bulk, NDJSON)
case('rides: _update_by_query by a runtime field', 'POST', f'{R}/_update_by_query?refresh=true', {'query': {'term': {'weekday': 'Sunday'}}, 'script': "if (ctx._source.paid == true) { ctx.op = 'noop' } else { ctx._source.need = 9 }"}, lambda r: {k: r[k] for k in ('total', 'updated', 'noops', 'deleted')})
case('rides: _reindex with a script', 'POST', '/_reindex?refresh=true', {'source': {'index': 'rides', 'query': {'range': {'n': {'lt': 20}}}}, 'dest': {'index': 'rides-2'}, 'script': {'source': "ctx._id = 'r' + ctx._id; ctx._source.keySet().removeIf(k -> k.length() > 4); if (ctx._source.n == 5) ctx.op = 'noop'"}}, lambda r: {k: r[k] for k in ('total', 'created', 'noops')}); case('rides: what became of them', 'POST', f'{R},rides-2/_search', {'query': {'bool': {'should': [{'range': {'need': {'gte': 4}}}, {'range': {'n': {'lt': 20}}}]}}, 'size': 90, 'sort': ['_index', 'n']}, lambda r: [[h['_index'], h['_id'], h['_source']] for h in r['hits']['hits']])
case('rides: terms of a script, also those with none', 'POST', '/rides-2/_search', {'size': 0, 'query': {'term': {'n': 1}}, 'aggs': {'x': {'terms': {'script': "doc['n'].value % 4 + '!'", 'min_doc_count': 0, 'order': {'_key': 'asc'}}}}}, aggs)
# Dates: which text a format takes, and how it shows one.
FORMATS = ['strict_date', 'date', 'yyyy-MM-dd', 'strict_date_time', 'date_time', 'date_time_no_millis', 'strict_date_optional_time', 'date_optional_time', 'strict_date_optional_time_nanos', 'basic_date', 'basic_date_time', 'date_hour', 'strict_ordinal_date', 'year_month', 'time', 'epoch_second', 'epoch_millis', 'dd/MM/yy', "EEEE d MMMM yyyy['T'HH:mm]", 'h:mm a, d MMM yyyy', "yyyy-MM-dd'T'HH:mm:ssX", 'yyyy-MM-dd HH:mm:ss.SSSZ', 'yyyyMMddHHmm', 'yyyy||dd.MM.yyyy']
case('index: dates', 'PUT', '/dates', {'mappings': {'properties': {'d': {'type': 'date'}, **{f'f{i}': {'type': 'date', 'format': f} for i, f in enumerate(FORMATS)}}}})
TIMES = ['2024-02-03', '2024-2-3', '2024-02', '2024', '2024-02-30', '2024-02-03T04', '2024-02-03T04Z', '2024-02-03T04:05', '2024-02-03T04:05:06', '2024-02-03T04:05:06Z', '2024-02-03T04:05:06+02', '2024-02-03T04:05:06+0200', '2024-02-03T04:05:06.7+02:00', '2024-02-03T04:05:06.789Z', '2024-02-03T04:05:06,789Z', '2024-02-03T24:00', '20240203', '20240203T040506.789Z', '202402030405', '2024-034', '04:05:06.789Z', '1706933106', '1706933106789', '-1.5', '03/02/24', 'Saturday 3 February 2024', 'Saturday 3 February 2024T04:05', 'Sat 3 Feb 2024', '4:05 PM, 3 Feb 2024', '2024-02-03 04:05:06.789+0200', '03.02.2024', '', 'soon']
case('dates: which ones are read', 'POST', '/dates/_bulk?refresh=true', lines(*(x for i in range(len(FORMATS)) for t in TIMES for x in ({'index': {'_id': f'{i} {t}'}}, {f'f{i}': t, 'n': i}))), bulk, NDJSON)
for i, f in enumerate(FORMATS): case(f'dates: {f}', 'POST', '/dates/_search', {'query': {'term': {'n': i}}, 'size': 40, 'docvalue_fields': [f'f{i}', {'field': f'f{i}', 'format': 'epoch_millis'}], 'fields': [f'f{i}'], '_source': False}, lambda r: sorted([h['_id'], h.get('fields')] for h in r['hits']['hits']))
case('dates: one more', 'PUT', '/dates/_doc/one?refresh=true', {'d': '2024-02-03T16:05:06.789Z'})
for f in ('strict_date_hour_minute', 'ordinal_date_time', 'basic_time', "EEE, d MMM ''yy h 'o''clock' a", 'yyyy-DDD', 'epoch_second', 'QQ', 'yyyyy', "yyyy-'", ''): case(f'dates: shown as {f}', 'POST', '/dates/_search', {'query': {'exists': {'field': 'd'}}, '_source': False, 'fields': [{'field': 'd', 'format': f}]}, whole, supported=f not in ('QQ', 'yyyyy'))
for f, v in [('MMMM yyyy', 'Feb 2024'), ('MMMM yyyy', 'February 2024'), ('date', '2024-2'), ('dd/MM/yyyy', '01/02/2024')]: case(f'dates: a range from {v} as {f}', 'POST', '/dates/_search', {'query': {'range': {'d': {'gte': v, 'format': f}}}}, total)

# Filters that ask a script about each word.
def only(s): return {'type': 'predicate_token_filter', 'script': {'source': s}}
def when(s, *names): return {'type': 'condition', 'filter': list(names), 'script': {'source': s}}
LONG = 'token.term.length() > 3'
case('index: filters with scripts', 'PUT', '/asked', {'settings': {'analysis': {'filter': {'some': {'type': 'stop', 'stopwords': ['three', 'four', 'Seven']}, 'as': {'type': 'synonym_graph', 'synonyms': ['four, vier acht', 'five => 5 5']}, 'grams': {'type': 'shingle', 'min_shingle_size': 3, 'max_shingle_size': 3}, 'mine': {'type': 'fingerprint'}, 'even': only('token.position % 2 == 0'),
    'small': when(LONG, 'lowercase', 'porter_stem'), 'dropped': when(LONG, 'some'), 'named': when(LONG, 'as'), 'together': when('token.position != 4', 'grams'), 'one': when(LONG, 'mine'), 'deep': when(LONG, 'even', 'reverse'), 'marked': when('token.keyword', 'reverse'), 'keep': {'type': 'keyword_marker', 'keywords': ['Seven']}, 'fails': only('1 / (token.position - 2) > -9')},
    'analyzer': {'small': {'tokenizer': 'standard', 'filter': ['small']}, 'fails': {'tokenizer': 'standard', 'filter': ['fails']}, 'long': {'tokenizer': 'standard', 'filter': ['small', 'dropped']}}}},
    'mappings': {'properties': {'a': {'type': 'text', 'analyzer': 'small'}, 'b': {'type': 'text', 'analyzer': 'fails'}, 'c': {'type': 'text', 'search_analyzer': 'fails', 'analyzer': 'standard'}, 'd': {'type': 'text', 'analyzer': 'long'}, 'n': {'type': 'nested', 'properties': {'b': {'type': 'text', 'analyzer': 'fails'}}}}}})
def asked(name, *filters, text='One tWo three AND four five six of Seven', **more): case(f'analyze: {name}', 'POST', '/asked/_analyze', {'tokenizer': 'standard', 'filter': list(filters), 'text': text, **more}, analyzed)
for f in ('small', 'dropped', 'named', 'together', 'one', 'deep', 'even'): asked(f'a script, {f}', f); asked(f'a script, {f} after stop, and in a list', 'stop', f, text=['One tWo three the of', 'the four five Seven of a', 'the', 'six'])
for s in ("token.term == 'One'", "token.term.toString() == 'One'", 'token.position > 2 && token.positionIncrement == 1', 'token.startOffset > 4 && token.endOffset < 20', "token.type == '<ALPHANUM>'", 'token.getTerm().charAt(0) >= (char)\'a\'', "token.term =~ /a/", 'token.nope', 'params.x', 'return 1', "throw new Exception('no')", "token.term.replaceAll(/[aeiou]/, m -> '').length() > 2"): asked(f'only {s}', only(s))
asked('a script about keywords', 'keep', 'marked'); asked('a stored script', {'type': 'predicate_token_filter', 'script': {'id': 'nope'}}); asked('a condition without filters', {'type': 'condition', 'script': {'source': 'true'}})
case('analyze: limit in a condition', 'POST', '/asked/_analyze', {'tokenizer': 'standard', 'filter': [when('true', 'limit')], 'text': 'a b'}, analyzed, supported=False)
for i, d in enumerate([{'a': 'Running the FOXES'}, {'b': 'one two'}, {'b': 'one two three'}, {'c': 'one two three four'}, {'n': [{'b': 'one'}, {'b': 'one two three'}]}, {'d': 'three words FOUR'}]): case(f'asked: a record, {i}', 'PUT', f'/asked/_doc/{i}?refresh=true', d, written)
for name, q in {'the same words': {'match': {'a': 'foxes run'}}, 'the script fails': {'match': {'c': 'one two three'}}, 'it does not': {'match': {'c': 'one two'}}, 'lenient': {'match': {'c': {'query': 'one two three', 'lenient': True}}}, 'a phrase': {'match_phrase': {'a': 'running the fox'}}, 'dropped': {'match_phrase': {'d': 'words four'}}}.items(): case(f'asked: {name}', 'POST', '/asked/_search', {'query': q}, ranked)
# A filter can't be one of its own, however far down.
for name, f in {'itself': {'m': {'type': 'multiplexer', 'filters': ['lowercase', 'm']}}, 'each other': {'m': when('true', 'n'), 'n': when('true', 'm')}, 'one that is not there': {'m': when('true', 'nope')}, 'its own name': {'lowercase': when('true', 'lowercase')}}.items(): case(f'index: a filter with {name}', 'PUT', '/asked-2', {'settings': {'analysis': {'filter': f, 'analyzer': {'a': {'tokenizer': 'standard', 'filter': [[*f][0]]}}}}})
for f in ('edge_ngram', 'common_grams', 'elision', 'truncate', 'ngram'): asked(f'{f} without settings, with an index', f, text='the Foxes'); split(f'{f} without settings', 'the Foxes', tokenizer='standard', filter=[f])
for f in ('stop', 'reverse', 'lowercase', 'trim', 'porter_stem', {'type': 'length', 'min': 2}): split(f'only the filter {f if isinstance(f, str) else f["type"]}', ' Red Lamps ', filter=[f])
for t in ('x b', 'a x c', 'x x c', 'a b x d', 'a b c x', 'x b c d', 'a x x d e'): split(f'shingles of three with gaps: {t}', [t, 'z'], tokenizer='standard', filter=[{'type': 'stop', 'stopwords': ['x']}, {'type': 'shingle', 'min_shingle_size': 3, 'max_shingle_size': 4}])
for t in (['one the !!', 'two'], ['one the', 'two']): split(f'a last stop word that stays: {t[0]}', t, tokenizer='standard', filter=[{'type': 'stop', 'remove_trailing': False}])
# Copies that a script sends elsewhere can be searched right away too.
case('rides: _reindex into two', 'POST', '/_reindex?refresh=true', {'source': {'index': 'asked'}, 'dest': {'index': 'asked-3'}, 'script': {'source': "if (ctx._id == '0') ctx._index = 'asked-4'"}}, lambda r: r['created'])
for i in (3, 4): case(f'rides: in asked-{i}', 'GET', f'/asked-{i}/_count', None, lambda r: r['count'])
case('scripts: null instanceof def', 'POST', '/_scripts/painless/_execute', {'script': {'source': 'def v = null; return [v instanceof def, v instanceof Object, null instanceof def]'}}, lambda r: r['result'])

# ---- running and comparing ------------------------------------------------------------------------------------------
# Templates: searches with parts to fill in.
T = '/_render/template'
def filled(name, source, path=T, **params): case(f'templates: {name}', 'POST', path, {'source': source, 'params': params}, lambda r: r['template_output'])
def inside_text(t): return '{"aggs": {"a": {"filter": {"match_all": {}}, "meta": {"x": "' + t + '"}}}}'
stuff = {'a': 1, 's': 'a "b" \\ é\n<c>&', 'l': [1, 2.5, 'x', None, [3], {'k': 1e-7}], 'none': [], 'o': {'k': 'v', 'n': {'m': 5}, 'z': None}, 'no': False, 'yes': True, 'zero': 0, 'os': [{'n': 1, 'k': [1, 2]}, {'n': 2, 'k': []}], 'q': 'a b&c=/?+', 'x.y': 7}
for name, t in {'values': '{{a}} {{ s }} {{o.k}} {{o.n.m}} {{l.0}} {{l.size}} {{os.1.n}} {{x.y}} {{nope}}{{o.z}}{{l.9}}', 'without escaping': '{{{a}}} {{&q}}', 'a list and a map': '{{l}} {{o}} {{none}}', 'a list': '{{#os}}{{n}}{{a}}{{#k}}{{.}}{{/k}}{{^k}}none{{/k}};{{/os}}',
                'what counts as nothing': ''.join('{{#%s}}%s{{/%s}}{{^%s}}not %s{{/%s}} ' % ((n,) * 6) for n in ('a', 's', 'none', 'o', 'no', 'yes', 'zero', 'nope', 'o.z')), 'JSON in it': '{{#o}}{{#n}}{{m}}{{a}}{{/n}}{{/o}}', 'join': "{{#join}}os.0.k{{/join}} {{#join delimiter=' or '}}os.0.k{{/join delimiter=' or '}} {{#join}}nope{{/join}} {{#join}}a{{/join}}",
                'url': '{{#url}}{{q}} {{s}}{{/url}}', 'other marks': '{{=<% %>=}}<%a%>{{a}}<%={{ }}=%>{{a}}', 'comments': 'a{{! no }}b', 'braces': '{ {a} }} {{{{a}}}}', 'join of nothing': '{{#join}}l{{/join}}'}.items(): filled(name, inside_text(t), **stuff)
for name, t in {'toJson': '{"terms": {"n": {{#toJson}}os.0.k{{/toJson}}}}', 'toJson of a number': '{"term": {"n": {{#toJson}}a{{/toJson}}}}', 'toJson of nothing': '{"term": {"n": {{#toJson}}nope{{/toJson}}}}', 'one part or another': '{"{{#yes}}match_all{{/yes}}{{^yes}}match_none{{/yes}}": {}}'}.items(): filled(name, '{"query": ' + t + '}', **stuff)
for name, t in {'not closed': '{{#a}}', 'closed twice': '{{/a}}', 'another closed': '{{#a}}{{/b}}', 'cut off': '{{a', 'empty': '{{}}', 'a part of its own': '{{> x}}', 'three for two': '{{{a}}', 'marks of one': '{{=<<=}}', 'not JSON': '{"query": ', 'a name twice': '{"size": 1, "size": 2}', 'a number': '3', 'not a search': '{"nope": 1}', 'an unknown query': '{"query": {"nope": {}}}', 'no text': ''}.items(): filled(name, t, a=1)
for name, b in {'an object': {'source': {'query': {'match': {'city': '{{c}}'}}, 'size': '{{n}}{{^n}}10{{/n}}'}, 'params': {'c': 'Oslo'}}, 'no params': {'source': '{"size": 1}'}, 'null for params': {'source': '{}', 'params': None}, 'a list of params': {'source': '{}', 'params': []}, 'neither': {'params': {}}, 'an unknown id': {'id': 'compat-nope'}, 'the last one counts': {'id': 'compat-nope', 'source': '{"size": 3}'}, 'an id after it': {'source': '{"size": 3}', 'id': 'compat-nope'}, 'the old name': {'inline': '{"size": 4}'}, 'something unknown': {'source': '{}', 'lang': 'mustache'}, 'a number for a source': {'source': 3}}.items(): case(f'templates: asked with {name}', 'POST', T, b, lambda r: r['template_output'])
S = '/_scripts/compat-city'
for name, path, script in (('put', S, {'lang': 'mustache', 'source': {'query': {'term': {'city': '{{c}}'}}, 'sort': ['n'], 'size': '{{n}}{{^n}}3{{/n}}'}}), ('plain text', S + '-plain', {'lang': 'mustache', 'source': '{"query": {"term": {"city": "{{c}}"}}}', 'options': {'content_type': 'text/plain'}}), ('another option', S + '-x', {'lang': 'mustache', 'source': '{}', 'options': {'x': 'y'}}), ('broken, as a script', S + '-broken', {'lang': 'mustache', 'source': '{{#a}}'}), ('broken, as a template', S + '-x/template', {'lang': 'mustache', 'source': '{{#a}}'}), ('for a score', S + '-x/score', {'lang': 'mustache', 'source': '{}'})): case(f'templates: {name}', 'PUT', path, {'script': script}, whole)
case('templates: shown', 'GET', S, None, whole); case('templates: kept, filled in', 'POST', T, {'id': 'compat-city', 'params': {'c': 'a"b'}}, whole); case('templates: kept, by its path', 'POST', T + '/compat-city', {'params': {'c': 'Rome'}, 'id': 'compat-nope'}, whole)
case('templates: kept as plain text', 'POST', T, {'id': 'compat-city-plain', 'params': {'c': 'a'}}, whole); case('templates: kept as plain text, not escaped', 'POST', T, {'id': 'compat-city-plain', 'params': {'c': 'a"b'}}, whole); case('templates: kept and broken', 'POST', T, {'id': 'compat-city-broken'}, whole); case('templates: no script', 'POST', f'{R}/_search', {'query': {'script': {'script': {'lang': 'mustache', 'source': '1'}}}}, whole)
def fill(name, body, more='', get=whole): case(f'templates: search, {name}', 'POST', f'{R}/_search/template{more}', body, get)
in_oslo = {'id': 'compat-city', 'params': {'c': 'Oslo'}}
cheap = {'source': '{"query": {"range": {"fare": {"lt": {{most}}}}}, "sort": ["n"], "_source": ["n"], "aggs": {"c": {"terms": {"field": "city"}}} {{#some}}, "size": {{some}}{{/some}} }', 'params': {'most': 20, 'some': 4}}
fill('kept', in_oslo); fill('with the request', cheap); fill('no name for a size', {**cheap, 'params': {'most': 20}}); fill('nothing given', {'source': cheap['source']}); fill('explain', {**in_oslo, 'explain': True}, get=lambda r: ['_explanation' in h for h in r['hits']['hits']]); fill('its own explain', {'source': {'explain': True}}, get=lambda r: ['_explanation' in h for h in r['hits']['hits']])
for q in ('size=1', 'from=2', 'q=n:3', 'sort=n:desc', '_source=false', 'track_total_hits=false', 'track_total_hits=2', 'rest_total_hits_as_int=true', 'typed_keys=true', 'routing=a', 'filter_path=hits.total', 'search_type=nope', 'size=x', 'scroll=1m&size=0', 'nope=1', 'timeout=5s', 'timeout=5'): fill(q, cheap, '?' + q)
for name, s, q in (('a total of its own', '{"track_total_hits": 3}', '?track_total_hits=true'), ('its own whole total', '{"track_total_hits": true}', '?track_total_hits=3'), ('a total that has to be whole', '{"track_total_hits": 3}', '?rest_total_hits_as_int=true'), ('from in a scroll', '{"from": 1}', '?scroll=1m'), ('a query that fails', '{"query": {"range": {"n": {"gte": "x"}}}}', '')): fill(name, {'source': s}, q)
case('templates: search, no index', 'POST', '/compat-none/_search/template', cheap, whole); case('templates: search, no index and broken', 'POST', '/compat-none/_search/template', {'source': '{{'}, whole); fill('no body', None)
def several_filled(name, *all, more=''): case(f'templates: _msearch, {name}', 'POST', f'{R}/_msearch/template{more}', lines(*[x for b in all for x in ({}, b)]), lambda r: [whole(x) if 'hits' in x else x['status'] for x in r['responses']], NDJSON)
several_filled('two', in_oslo, cheap); several_filled('total as a number', cheap, more='?rest_total_hits_as_int=true'); several_filled('one unknown', in_oslo, {'id': 'compat-nope'}, cheap); several_filled('one broken', {'source': '{{#a}}'}, cheap); several_filled('one no JSON', {'source': '{"size"'}, cheap); several_filled('one that fails', {'source': '{"query": {"range": {"n": {"gte": "x"}}}}'}, cheap); several_filled('one no search', {'source': '{"nope": 1}'}, cheap); several_filled('one with something unknown', cheap, {'source': '{}', 'x': 1}); several_filled('one without a template', cheap, {'params': {}})
for s in ('', '-plain', '-broken'): case(f'templates: forget compat-city{s}', 'DELETE', S + s, None, whole)

# What's wrong in any request.
for k in ('query', 'sort', 'size', '_source', 'aggs', 'highlight', 'timeout'): ride(f'null for {k}', {k: None})
for t in ('5s', '1', 'x', '1.5s', '1M', '-1', 5): ride(f'timeout of {t!r}', {'timeout': t, 'size': 1})
case('rides: a name twice', 'POST', f'{R}/_search', '{"size": 1, "query": {"match_all": {}}, "size": 2}', whole); case('rides: a name twice in a record', 'PUT', f'{R}/_doc/twice', '{"n": 1, "n": 2}', whole)
ride('null for an operator', {'query': {'match': {'city': {'query': 'Oslo', 'operator': None}}}}); rided('null for a size', {'x': {'terms': {'field': 'city', 'size': None}}})
# Scores that replace others, with a boost around them.
def weighed(join='replace', name=None, **f): return {'function_score': {'query': loud, 'functions': [{'filter': {'range': {'n': {'gte': 50}}}, 'weight': 2, **f}], 'boost_mode': join, 'score_mode': 'sum', **({'_name': name} if name else {})}}
for join in ('replace', 'sum', 'avg', 'max', 'multiply'):
    for around, q in {'must': lambda q: {'bool': {'must': [q], 'boost': 3}}, 'should': lambda q: {'bool': {'should': [q, {'match_all': {}}], 'boost': 3}}, 'dis_max': lambda q: {'dis_max': {'queries': [q, {'term': {'n': 60}}], 'boost': 3}}, 'two bools': lambda q: {'bool': {'must': [{'bool': {'must': [q, {'match_all': {}}], 'boost': 2}}], 'boost': 3}}}.items(): ride(f'function_score, {join} in a boosted {around}', {'query': q(weighed(join)), 'sort': ['_score', 'n']})
ride('script_score in a boosted must', {'query': {'bool': {'must': [{'script_score': {'query': loud, 'script': {'source': "doc['need'].value + 1"}}}, {'script': {'script': "doc['n'].value > 3"}}], 'boost': 3}}, 'sort': ['_score', 'n']})
# The names of functions stand for what they give.
early = {'range': {'n': {'lt': 60, '_name': 'early'}}}
for name, f in {'a weight': {'filter': early}, 'a weight and a script': {'filter': early, 'script_score': {'script': {'source': '3'}}}, 'a name of its own': {'filter': early, '_name': 'mine'}, 'a name in a bool': {'filter': {'bool': {'must': [early], '_name': 'around'}}}}.items():
    for more in ('', '?include_named_queries_score=true'): case(f'rides: named functions, {name}{more}', 'POST', f'{R}/_search{more}', {'size': 40, '_source': False, 'query': weighed(name='all', **f), 'sort': ['n']}, whole)
# A number from the best record of each bucket.
def best(path, top={'size': 1, 'sort': [{'fare': 'desc'}]}, **o): return {'x': {'terms': {'field': 'city'}, 'aggs': {'h': {'top_hits': top}, 'z': {'bucket_script': {'buckets_path': {'v': path}, 'script': 'params.v * 2', **o}}}}}
for p in ('h[_source.n]', 'h[_sort]', 'h[_score]', 'h[_source.city]', 'h[_source.nope]', 'h[_source.stops]', 'h[nope]', 'h'): rided(f'top_hits, {p}', best(p))
rided('top_hits, _score', best('h[_score]', {'size': 1})); rided('top_hits, two', best('h[_source.n]', {'size': 2})); rided('top_hits, zeros', best('h[_score]', gap_policy='insert_zeros')); rided('top_hits, the best of the best', {**best('h[_source.n]'), 'm': {'max_bucket': {'buckets_path': 'x>h[_source.n]'}}})
case('scripts: MovingFunctions', 'POST', '/_scripts/painless/_execute', {'script': {'source': 'MovingFunctions.max(new double[] {1.0, 2.0, -1234})'}}, whole)
# How often a script can go around its loops, which not every kind of script is held to.
around = 'long x = 0; for (int i = 0; i < %d; i++) x += i; '
for name, s in {'for, one less': 'for (int i = 0; i < 999999; i++) {} return 1', 'for': 'for (int i = 0; i < 1000000; i++) {} return 1', 'while, one less': 'int i = 0; while (i < 999999) { i++ } return 1', 'while': 'int i = 0; while (i < 1000000) { i++ } return 1', 'do': 'int i = 0; do { i++ } while (i < 1000000); return 1', 'do, one more': 'int i = 0; do { i++ } while (i < 1000001); return 1',
                'two after each other': 'for (int i = 0; i < 600000; i++) {} for (int i = 0; i < 600000; i++) {} return 1', 'two in each other': 'for (int i = 0; i < 998; i++) { for (int j = 0; j < 1000; j++) {} } return 1', 'two in each other, a few more': 'for (int i = 0; i < 1000; i++) { for (int j = 0; j < 999; j++) {} } return 1',
                'for each': 'def l = Collections.nCopies(1000001, 1); long x = 0; for (def n : l) { x += n } return x', 'a function, twice': 'int f(int n) { for (int i = 0; i < n; i++) {} return 1 } f(600000); f(600000); return 1', 'a function': 'int f(int n) { for (int i = 0; i < n; i++) {} return 1 } return f(1000001)', 'without an end': 'for (;;) {}', 'without an end, caught': 'try { for (;;) {} } catch (Exception e) { return 5 }'}.items():
    case(f'scripts: loops, {name}', 'POST', '/_scripts/painless/_execute', {'script': {'source': s}}, whole)
one = {'term': {'n': 1}}; long = around % 1000001
for name, body in {'script_fields': {'script_fields': {'f': {'script': long + 'return x'}}}, 'script': {'query': {'bool': {'filter': [one, {'script': {'script': long + 'return x > 0'}}]}}}, 'script_score': {'query': {'script_score': {'query': one, 'script': {'source': long + 'return 2'}}}}, 'function_score': {'query': {'function_score': {'query': one, 'script_score': {'script': {'source': long + 'return 2'}}}}},
                   'sort': {'sort': {'_script': {'type': 'number', 'script': long + 'return x'}}}, 'fields': {'runtime_mappings': {'r': {'type': 'long', 'script': long + 'emit(x)'}}, 'fields': ['r']}, 'aggregation': {'aggs': {'a': {'sum': {'script': long + 'return x'}}}}, 'reduce_script': {'aggs': {'a': {'scripted_metric': {'map_script': '', 'combine_script': 'return 1', 'reduce_script': long + 'return x'}}}}}.items():
    ride(f'a long loop in {name}', {'query': one, **body})
case('rides: a long loop in _update', 'POST', f'{R}/_update/1', {'script': long + 'ctx._source.x = x'}, whole)
# Lists and maps that are in themselves, or in very many others.
for name, s in {'a list in itself': 'def l = []; l.add(l); return l', 'a map in itself': "def m = [:]; m.put('a', m); return m", 'a list in itself, further down': "def l = []; l.add(['a': l]); return l", 'as text': "def l = [1]; l.add(l); def m = ['a': 1]; m.b = m; return l.toString() + m", 'its size': 'def l = []; l.add(l); return l.size()', 'without itself': 'def l = []; l.add(l); l.removeAll([l]); return l.size()',
                'many copies': "return Collections.nCopies(2000000, 'a').size()", 'fifty deep': 'def l = [1]; for (int i = 0; i < 50; i++) { l = [l] } return l', 'the same twice': 'def l = [1]; return [l, l]'}.items(): ride(f'a script that gives {name}', {'query': one, 'script_fields': {'f': {'script': s}}})
down = "def x = [:]; def y = x; for (int i = 1; i < params.n; i++) { def z = [:]; y.a = z; y = z } y.a = 1; ctx._source.x = x"
case('scripts: an index for deep records', 'PUT', '/asked-5', {'mappings': {'dynamic': False}}, whole); case('scripts: a deep record', 'PUT', '/asked-5/_doc/1', {'n': 1}, whole)
case('scripts: a deep record, changed', 'POST', '/asked-5/_update/1?refresh=true', {'script': {'source': down, 'params': {'n': 120}}}, whole); case('scripts: a deep record, read', 'GET', '/asked-5/_doc/1', None, whole); case('scripts: a deep record, found', 'POST', '/asked-5/_search', {}, whole)

# Fields that are read from the record, vectors, plain values as objects, and dates that a script reads.
kinds = {'b': 'boolean', 'p': 'geo_point', 'k': 'keyword', 'l': 'long', 'i': 'integer', 's': 'short', 'y': 'byte', 'd': 'double', 'f': 'float', 'h': 'half_float'}
case('scripts: an index for fields without columns', 'PUT', '/asked-6', {'mappings': {'properties': {**{k: {'type': t, 'doc_values': False} for k, t in kinds.items()}, 'c': {'type': 'scaled_float', 'scaling_factor': 100, 'doc_values': False}, 't': {'type': 'text'},
     **{f'v{e}': {'type': 'dense_vector', 'dims': n, 'element_type': e, 'index': False} for e, n in (('float', 3), ('byte', 3), ('bit', 16))}}}}, whole)
case('scripts: a record for them', 'PUT', '/asked-6/_doc/1?refresh=true', {'b': [True, 'false', True], 'p': [[-71.34, 41.12], [60.32, 21.25], [-71.34, 41.12]], 'k': ['one', 'an', 'one'], 'l': [1152921504606846976, -1, '5', None], 'i': [5, -17, 29.7], 's': [6, -18, 6], 'y': [1, -8, -8], 'd': [3.141592653588, -1.0],
     'f': [2.234, 1.123], 'h': [2.234, 1.123], 'c': [2.557, -3.5], 'vfloat': [1, 2, 2.5], 'vbyte': [1, -2, 2], 'vbit': [3, -128], 't': '\U0001f600. "$5 desk, or a chair. "$6 desk'}, whole)
case('scripts: a record with nothing', 'PUT', '/asked-6/_doc/2?refresh=true', {'n': 1}, whole)
def alone(name, script, id='1'): case(f'scripts: {name}', 'POST', '/asked-6/_search', {'query': {'ids': {'values': [id]}}, 'script_fields': {'x': {'script': script}}}, whole)
for k, none in {'b': 'true', 'l': '0L', 'i': '0', 's': '(short)0', 'y': '(byte)0', 'd': '0', 'f': '0', 'h': '0', 'c': '0', 'k': "''"}.items(): alone(f'[{k}] without columns', f"def a = [field('{k}').size()]; for (int i = 0; i < 4; i++) a.add(field('{k}').get(i, {none})); return a")
alone('places without columns', "def a = []; for (int i = 0; i < 4; i++) { def p = field('p').get(i, new GeoPoint()); a.add(p.lat); a.add(p.lon) } return a"); alone('[doc] without columns', "doc['l'].value")
for e in ('float', 'byte', 'bit'):
    for s in ("doc['%s'].magnitude", "doc['%s'].vectorValue", "field('%s').get().magnitude", "field('%s').get().size()", "field('%s').get().dims", "field('%s').get().isEmpty()", "field('%s').get().vector", "field('%s').get(null) == null"):
        for id in '12': alone(f'{s % ("v" + e)} of {id}', s % f'v{e}', id)
for s in ("'abc'.charAt(1).toString()", 'int i = 5; i.toString() + i.hashCode()', 'int i = 5; i.equals(5)', 'long i = 5; i.equals(5)', 'long i = 5; i.equals(5L)', 'double d = 1.5; d.intValue()', 'int i = 5; i.compareTo(6)', '5.5.toString()', 'true.toString()', "'abc'.length().toString()"): alone(f'a method of a plain value, {s}', s)
for t, s in {'date': "emit(parse('2024-01-02')); emit(parse(5))", 'boolean': 'emit(true); emit(false); emit(true)', 'long': 'emit(3); emit(1); emit(3)', 'keyword': "emit('b'); emit('a')"}.items(): case(f'scripts: _execute for a {t}', 'POST', '/_scripts/painless/_execute', {'script': s, 'context': f'{t}_field', 'context_setup': {'index': 'asked-6', 'document': {}}}, whole)
case('scripts: parse has the format of the field', 'POST', '/asked-6/_search', {'_source': False, 'query': {'ids': {'values': ['1']}}, 'runtime_mappings': {'e': {'type': 'date', 'format': 'dd/MM/yyyy', 'script': "emit(parse('03/02/2021'))"}}, 'fields': ['e']}, whole)
for s in ('ctx._source.r = metadata().routing', 'ctx._source.r = metadata().version', 'ctx._source.r = ctx._routing', 'ctx._source.r = metadata().id'): case(f'scripts: a record that is not there yet, {s}', 'POST', '/asked-6/_update/9?_source=true', {'scripted_upsert': True, 'upsert': {}, 'script': s}, lambda r: r['get']['_source'])
case('highlight: a symbol at the start', 'POST', '/asked-6/_search', {'_source': False, 'query': {'match': {'t': 'desk'}}, 'highlight': {'fields': {'t': {'fragment_size': 12}}}}, lambda r: r['hits']['hits'][0]['highlight'])

# ---- Elasticsearch's own processors, in pipelines -------------------------------------------------------------------
def timeless(v): return {k: timeless(x) for k, x in v.items() if k not in ('timestamp', 'ingest_took', 'took', 'created_date', 'created_date_millis', 'modified_date', 'modified_date_millis', '_shards', 'script_stack', 'position')} if isinstance(v, dict) else [timeless(x) for x in v] if isinstance(v, list) else v
def simulated(name, processors, *docs, **more): case(f'pipelines: {name}', 'POST', '/_ingest/pipeline/_simulate', {'pipeline': {'processors': processors, **more}, 'docs': [{'_index': 'piped', '_id': str(i), '_source': d} for i, d in enumerate(docs)]}, timeless)
full = {'s': ' Hello, World ', 'n': '42', 'l': ['b', 'a', 'c'], 'o': {'k': 'v', 'x.y': 1}, 'u': 'https://me:pw@example.com:8080/a/b.html?q=1#top', 'line': '10.0.0.1 - frank [10/Oct/2000:13:55:36 -0700] "GET /a.gif HTTP/1.0" 200 2326', 'csv': 'a,"b ""c""",, d', 'kv': 'a=1&b=2&a=3',
        'html': '<p>fat &amp; <b>bold</b></p>', 'json': '{"a": [1, {"b": null}], "c": 1.50}', 'size': '1.5kb', 'when': '2024-02-30', 'day': '03 Feb 2024 04:05:06', 'z': None}
for name, p in {'set': {'set': {'field': 'a.b', 'value': '{{o.k}}-{{{s}}}'}}, 'set, copied': {'set': {'field': 'a', 'copy_from': 'o'}}, 'set, not over': {'set': {'field': 'n', 'value': 1, 'override': False}}, 'append': {'append': {'field': 'l', 'value': ['a', '{{n}}'], 'allow_duplicates': False}},
                'remove': {'remove': {'field': ['s', 'o.k']}}, 'remove, kept': {'remove': {'keep': ['s', 'o.k']}}, 'rename': {'rename': {'field': 'n', 'target_field': 'm.n'}}, 'rename, there already': {'rename': {'field': 'n', 'target_field': 's'}}, 'rename, not there': {'rename': {'field': 'nope', 'target_field': 'x'}},
                'convert': {'convert': {'field': 'n', 'type': 'integer'}}, 'convert, not a number': {'convert': {'field': 's', 'type': 'long'}}, 'convert, auto': {'convert': {'field': 'l', 'type': 'auto'}}, 'convert, ip': {'convert': {'field': 'n', 'type': 'ip'}},
                'date': {'date': {'field': 'day', 'formats': ['ISO8601', 'dd MMM yyyy HH:mm:ss'], 'timezone': 'Europe/Oslo'}}, 'date, not one': {'date': {'field': 's', 'formats': ['ISO8601']}}, 'date, another shape': {'date': {'field': 'day', 'formats': ['dd MMM yyyy HH:mm:ss'], 'target_field': 'd', 'output_format': 'EEE yyyy/MM/dd XX'}},
                'split': {'split': {'field': 's', 'separator': ',\\s*'}}, 'join': {'join': {'field': 'l', 'separator': '-'}}, 'sort': {'sort': {'field': 'l', 'order': 'desc'}}, 'trim': {'trim': {'field': 's'}}, 'uppercase': {'uppercase': {'field': 'l'}}, 'lowercase': {'lowercase': {'field': 's', 'target_field': 'low'}}, 'gsub': {'gsub': {'field': 's', 'pattern': '(\\w)l+', 'replacement': '$1L'}},
                'bytes': {'bytes': {'field': 'size'}}, 'html_strip': {'html_strip': {'field': 'html'}}, 'json': {'json': {'field': 'json', 'target_field': 'j'}}, 'json, at the root': {'json': {'field': 'json', 'add_to_root': True}}, 'json, not any': {'json': {'field': 's'}}, 'kv': {'kv': {'field': 'kv', 'field_split': '&', 'value_split': '='}}, 'kv, some': {'kv': {'field': 'kv', 'field_split': '&', 'value_split': '=', 'include_keys': ['b'], 'prefix': 'p_'}},
                'csv': {'csv': {'field': 'csv', 'target_fields': ['a', 'b', 'c', 'd', 'e'], 'empty_value': '-', 'trim': True}}, 'dissect': {'dissect': {'field': 'line', 'pattern': '%{ip} %{?skip} %{user} [%{+at} %{+at}] "%{verb} %{path} %{*k}/%{&k}" %{->} %{size}'}}, 'dissect, no match': {'dissect': {'field': 's', 'pattern': '%{a}|%{b}'}},
                'grok': {'grok': {'field': 'line', 'patterns': ['%{NUMBER:n:int}$', '%{COMMONAPACHELOG}']}}, 'grok, the new names': {'grok': {'field': 'line', 'patterns': ['%{COMMONAPACHELOG}'], 'ecs_compatibility': 'v1'}}, 'grok, own patterns': {'grok': {'field': 's', 'patterns': ['%{GREETING:hi}, %{WORD:whom}'], 'pattern_definitions': {'GREETING': 'Hell?o|Hi|Hello'}, 'trace_match': True}}, 'grok, no match': {'grok': {'field': 's', 'patterns': ['%{IP:ip}']}}, 'grok, unknown': {'grok': {'field': 's', 'patterns': ['%{NOPE:x}']}},
                'uri_parts': {'uri_parts': {'field': 'u', 'remove_if_successful': True}}, 'urldecode': {'urldecode': {'field': 'u'}}, 'dot_expander': {'dot_expander': {'field': 'x.y', 'path': 'o'}}, 'foreach': {'foreach': {'field': 'l', 'processor': {'uppercase': {'field': '_ingest._value'}}}}, 'foreach, a map': {'foreach': {'field': 'o', 'processor': {'set': {'field': '_ingest._key', 'value': 'new_{{_ingest._key}}'}}}},
                'script': {'script': {'source': "ctx.l.add(params.x); ctx.len = ctx.s.length(); ctx._id = 'other'", 'params': {'x': 'd'}}}, 'script, fields': {'script': {'source': "field('a.b').set(field('n').get('') + '!'); field('o.k').move('k')"}}, 'script, wrong': {'script': {'source': 'ctx.nope.x = 1'}}, 'drop': {'drop': {'if': "ctx.n == '42'"}}, 'fail': {'fail': {'message': 'no {{n}}'}},
                'terminate': {'terminate': {}}, 'if': {'set': {'if': "ctx.o?.k == 'v' && ctx.l.contains('a')", 'field': 'yes', 'value': True}}, 'a wrong if': {'set': {'if': 'ctx.', 'field': 'x', 'value': 1}}, 'ignore_failure': {'fail': {'message': 'x', 'ignore_failure': True}}, 'on_failure': {'fail': {'message': 'x', 'tag': 'T', 'on_failure': [{'set': {'field': 'e', 'value': '{{_ingest.on_failure_message}} {{_ingest.on_failure_processor_type}} {{_ingest.on_failure_processor_tag}}'}}]}},
                'an unknown one': {'nope': {'field': 'x'}}, 'an unknown setting': {'set': {'field': 'x', 'value': 1, 'nope': 2}}, 'a missing setting': {'set': {'value': 1}}, 'the wrong kind of setting': {'trim': {'field': 5}}}.items(): simulated(name, [p, {'set': {'field': 'after', 'value': '{{_id}}'}}], full)
simulated('an error of its own for each record', [{'convert': {'field': 'n', 'type': 'float'}}], {'n': 1}, {'n': 'x'}, {}, {'n': [1, '2.5']}); simulated('on_failure of the pipeline', [{'fail': {'message': 'x'}}], {'n': 1}, on_failure=[{'set': {'field': 'e', 'value': '{{_ingest.on_failure_message}}'}}])
case('pipelines: step by step', 'POST', '/_ingest/pipeline/_simulate?verbose=true', {'pipeline': {'processors': [{'set': {'field': 'a', 'value': 1, 'tag': 't', 'description': 'd'}}, {'trim': {'field': 'b', 'if': 'ctx.a == 2'}}, {'fail': {'message': 'x', 'ignore_failure': True}}, {'fail': {'message': 'y'}}, {'drop': {}}]}, 'docs': [{'_source': {}}]}, timeless)
def piped(name, method, path, body=None, get=timeless, **kw): case(f'pipelines: {name}', method, path, body, get, **kw)
piped('make one', 'PUT', '/_ingest/pipeline/piped-a', {'description': 'A', 'version': 3, '_meta': {'by': 'me'}, 'processors': [{'set': {'field': 'by', 'value': 'a'}}, {'drop': {'if': 'ctx.skip == true'}}, {'fail': {'if': 'ctx.bad == true', 'message': 'bad one'}}]})
piped('make another', 'PUT', '/_ingest/pipeline/piped-b', {'processors': [{'pipeline': {'name': 'piped-a'}}, {'set': {'field': 'then', 'value': '{{by}}b'}}, {'set': {'if': 'ctx.to != null', 'field': '_index', 'value': '{{to}}'}}]}); piped('make a last one', 'PUT', '/_ingest/pipeline/piped-last', {'processors': [{'set': {'field': 'last', 'value': '{{_index}}'}}]})
piped('read one', 'GET', '/_ingest/pipeline/piped-a'); piped('read some', 'GET', '/_ingest/pipeline/piped-*?summary=true'); piped('read one that is not there', 'GET', '/_ingest/pipeline/piped-nope'); piped('one that is wrong', 'PUT', '/_ingest/pipeline/piped-c', {'processors': [{'grok': {'field': 'x', 'patterns': ['(']}}]}); piped('one with something unknown', 'PUT', '/_ingest/pipeline/piped-c', {'processors': [], 'nope': 1})
piped('an index with two', 'PUT', '/piped', {'settings': {'default_pipeline': 'piped-b', 'final_pipeline': 'piped-last'}})
for i, (more, d) in enumerate([('', {'n': 1}), ('?pipeline=piped-a', {'n': 2}), ('?pipeline=_none', {'n': 3}), ('', {'skip': True}), ('', {'bad': True}), ('', {'to': 'piped-2'}), ('?pipeline=piped-nope', {'n': 7})]): piped(f'save {i}', 'PUT', f'/piped/_doc/{i}{more}', d)
piped('save many', 'POST', '/_bulk?pipeline=piped-a', lines({'index': {'_index': 'piped', '_id': 'a'}}, {'n': 1}, {'index': {'_index': 'piped', '_id': 'b', 'pipeline': 'piped-b'}}, {'n': 2}, {'create': {'_index': 'piped', '_id': 'c'}}, {'skip': True}, {'index': {'_index': 'piped', '_id': 'd'}}, {'bad': True}, {'update': {'_index': 'piped', '_id': 'a'}}, {'doc': {'n': 5}}, {'delete': {'_index': 'piped', '_id': '1'}}), ctype=NDJSON)
piped('change one', 'POST', '/piped/_update/0', {'doc': {'more': 1}}); piped('make a changed one', 'POST', '/piped/_update/u', {'doc': {'more': 1}, 'doc_as_upsert': True}); case('pipelines: refresh', 'POST', '/piped*/_refresh', None, ok)
piped('run one over all', 'POST', '/piped/_update_by_query?pipeline=piped-last&refresh=true', {'query': {'exists': {'field': 'n'}}}, lambda r: {k: r[k] for k in ('total', 'updated', 'noops')}); piped('copy through one', 'POST', '/_reindex?refresh=true', {'source': {'index': 'piped'}, 'dest': {'index': 'piped-3', 'pipeline': 'piped-a'}}, lambda r: {k: r[k] for k in ('total', 'created', 'noops')})
for i in ('piped', 'piped-2', 'piped-3'): piped(f'what is in {i}', 'POST', f'/{i}/_search', {'size': 50}, lambda r: sorted([h['_id'], h['_source']] for h in r['hits']['hits']))
piped('one that is in use', 'DELETE', '/_ingest/pipeline/piped-b'); piped('take one away', 'DELETE', '/_ingest/pipeline/piped-a'); piped('take one away that is not there', 'DELETE', '/_ingest/pipeline/piped-nope')
# A version that has to be there, records that are inside themselves, and pipelines that are.
step = [{'set': {'field': 'by', 'value': 'c'}}]
for i, (more, v) in enumerate([('?if_version=1', None), ('', None), ('?if_version=0', None), ('', 1), ('?if_version=2', None), ('?if_version=1', 1), ('?if_version=1', 5), ('?if_version=5', None), ('?if_version=x', None)]): piped(f'a version that has to be there {i}', 'PUT', f'/_ingest/pipeline/piped-c{more}', {'processors': step, **({} if v is None else {'version': v})})
piped('which version it is', 'GET', '/_ingest/pipeline/piped-c'); case('pipelines: dates for people', 'GET', '/_ingest/pipeline/piped-c?human', None, lambda r: {k: v[-1] if isinstance(v, str) else v > 10 ** 12 for k, v in r['piped-c'].items() if 'date' in k})
for how, script in {'itself': 'ctx.a = ctx', 'a list in itself': 'ctx.a = [1]; ctx.a.add(ctx.a)', 'a map in itself': 'ctx.a = [:]; ctx.a.b = ctx.a', 'taken out again': "ctx.a = ctx; ctx.remove('a')"}.items():
    for then, more in {'': {}, ', ignored': {'ignore_failure': True}, ', and then another': {'on_failure': step}}.items():
        piped(f'one with {how}{then}', 'PUT', '/_ingest/pipeline/piped-c', {'processors': [{'script': {'source': script, **more}}]})
        piped(f'save {how}{then}', 'PUT', '/piped-3/_doc/loop?pipeline=piped-c', {'n': 1}, lambda r: r.get('error') or r['_id'])
        for v in ('', '?verbose=true'): piped(f'try {how}{then}{v}', 'POST', f'/_ingest/pipeline/piped-c/_simulate{v}', {'docs': [{'_index': 'piped', '_id': '1', '_source': {'n': 1}}]})
piped('what that saved', 'GET', '/piped-3/_doc/loop', None, lambda r: r['_source'])
piped('a circle, first', 'PUT', '/_ingest/pipeline/piped-a', {'processors': []}); piped('a circle, second', 'PUT', '/_ingest/pipeline/piped-b', {'processors': [{'pipeline': {'name': 'piped-a'}}]}); piped('a circle, closed', 'PUT', '/_ingest/pipeline/piped-a', {'processors': [{'pipeline': {'name': 'piped-b'}}]})
for then, more in {'': {}, ', ignored': {'ignore_failure': True}, ', and then another': {'on_failure': step}}.items():
    for v in ('', '?verbose=true'): piped(f'in a circle{then}{v}', 'POST', f'/_ingest/pipeline/_simulate{v}', {'pipeline': {'processors': [*step, {'pipeline': {'name': 'piped-b', **more}}, {'set': {'field': 'after', 'value': 1}}]}, 'docs': [{'_index': 'piped', '_id': '1', '_source': {'n': 1}}]})
for name, p in {'grok, only to see': {'grok': {'field': 'line', 'patterns': ['%{NUMBER:n:int}$'], 'validate_only': True, 'trace_match': True}}, 'grok, only to see that it does not': {'grok': {'field': 'n', 'patterns': ['%{IP:x}'], 'validate_only': True}}, 'kv, in a field that is said': {'kv': {'field': '{{which}}', 'target_field': '{{o.k}}', 'field_split': ' ', 'value_split': '='}}, 'kv, in none': {'kv': {'field': '{{nope}}', 'field_split': ' ', 'value_split': '='}},
                'script, with its metadata': {'script': {'source': "String f(Metadata m) { m.index } Metadata m = metadata(); m.id += '!'; ctx.x = f(m); ctx.y = m instanceof Metadata"}}, 'script, another kind of metadata': {'script': {'source': 'List l = metadata()'}}, 'script, new metadata': {'script': {'source': 'new Metadata()'}}}.items(): simulated(name, [p], {**full, 'which': 'pairs', 'pairs': 'a=1 b=2'})

# ---- combinations of many fields ------------------------------------------------------------------------------------
case('combos: make', 'PUT', '/combos', {'mappings': {'properties': {'k': {'type': 'keyword'}, 'n': {'type': 'integer'}, 'f': {'type': 'double'}, 'd': {'type': 'date'}, 'b': {'type': 'boolean'}, 'i': {'type': 'ip'}, 'u': {'type': 'unsigned_long'}}}}, ok)
case('combos: fill', 'POST', '/combos/_bulk?refresh=true', lines(*[x for i in range(60) for x in ({'index': {'_id': str(i)}}, {k: v for j, (k, v) in enumerate({'k': [['a', 'B'], 'é', 'zz'][i % 3], 'n': [-3, 7][i % 2], 'f': [-1.5, 1e9, .5][i * i % 5 % 3], 'd': ['2024-01-01', '1969-05-05'][i % 2], 'b': i % 4 == 0, 'i': ['10.0.0.1', '::1'][i * i % 3 % 2], 'u': [1, 2 ** 64 - 1, 2 ** 63][i % 3]}.items()) if (i + j) % 11})]), ok)
for i, (fields, more) in enumerate([('ku', {}), ('uf', {'order': {'_key': 'desc'}}), ('kni', {'order': [{'m': 'desc'}, {'_key': 'asc'}], 'size': 5}), ('kndb', {'min_doc_count': 3}), ('kfdbi', {'size': 20}), ('uibdfnk', {'order': {'_count': 'asc'}})]):
    case(f'combos: {i}', 'POST', '/combos/_search', {'size': 0, 'aggs': {'x': {'multi_terms': {'terms': [{'field': x, **({'missing': {'k': 'm', 'n': 5}[x]} if x in 'kn' and i % 2 else {})} for x in fields], **more}, 'aggs': {'m': {'max': {'field': 'n'}}}}}}, lambda r: r['aggregations'])

# ---- deleting with a script while copying versions ------------------------------------------------------------------
case('drops: make', 'PUT', '/drops/_doc/1?refresh=true', {'n': 1}, ok)
case('drops: copy', 'POST', '/_reindex?refresh=true', {'source': {'index': 'drops'}, 'dest': {'index': 'drops-2'}}, ok)
for kind, code in (('external', "ctx.op = 'delete'"), ('external_gte', "ctx.op = 'delete'; ctx._version = 9"), ('external', "ctx.op = 'delete'; ctx._version = null"), ('internal', "ctx.op = 'delete'")):
    case(f'drops: {kind} {code}', 'POST', '/_reindex?refresh=true', {'source': {'index': 'drops'}, 'dest': {'index': 'drops-2', 'version_type': kind}, 'script': {'source': code}}, lambda r: r['error']['reason'] if 'error' in r else [r['total'], r['deleted'], r['created'], r['version_conflicts']])
    case(f'drops: left {kind} {code}', 'POST', '/drops-2/_count', None, lambda r: r['count'])

# ---- whole numbers in one index, fractions in the other -------------------------------------------------------------
for name, kind, values in (('zeros-1', 'integer', [0, 1, 2, -3, 0]), ('zeros-2', 'double', [0.0, 1.0, 2.5, -3.0, -0.0, 7])):
    case(f'zeros: make {name}', 'PUT', f'/{name}', {'mappings': {'properties': {'n': {'type': kind}, 'g': {'type': 'keyword'}}}}, ok)
    case(f'zeros: fill {name}', 'POST', f'/{name}/_bulk?refresh=true', lines(*[x for i, n in enumerate(values) for x in ({'index': {'_id': str(i)}}, {'n': n, 'g': 'ab'[i % 2]})], {'index': {'_id': 'none'}}, {'g': 'a'}), ok)
for more in ({}, {'missing': 0}, {'missing': 9}):
    for path in ('zeros-1', 'zeros-2', 'zeros-1,zeros-2'):
        case(f'zeros: {path} {more}', 'POST', f'/{path}/_search', {'size': 0, 'aggs': {'n': {'cardinality': {'field': 'n', **more}}, 'g': {'terms': {'field': 'g'}, 'aggs': {'n': {'cardinality': {'field': 'n', **more}}}}}}, lambda r: r['aggregations'])

# ---- kinds of fields, compared with Elasticsearch by tests/fuzzers/kinds.py -----------------------------------------
case('kinds: make', 'PUT', '/kinds', {'settings': one_shard, 'mappings': {'properties': {'i': {'type': 'integer'}, 'b': {'type': 'boolean'}, 'low': {'type': 'keyword', 'normalizer': 'lowercase'}, 'k': {'type': 'keyword'}, 'm': {'type': 'match_only_text'}, 'fd': {'type': 'text', 'fielddata': True},
    'made': {'type': 'keyword', 'normalizer': 'lowercase', 'script': "for (def k : doc['k']) { emit(k) }"}, 'a': {'type': 'nested', 'properties': {'t': {'type': 'text'}, 'n': {'type': 'integer'}, 'o': {'type': 'nested', 'properties': {'n': {'type': 'integer'}}}}}}}}, ok)
case('kinds: fill', 'POST', '/kinds/_bulk?refresh=true', lines(*[x for i, (b, w) in enumerate([(True, 'Red fox'), ([True, False], 'the red box'), (False, 'Foxes run'), ([False, False], 'box red red'), (None, 'Zed'), ([True, True], 'apple')])
    for x in ({'index': {'_id': str(i)}}, {**({} if b is None else {'b': b}), 'low': w, 'i': i, 'k': w.split(), 'm': w, 'fd': w, 'a': [{'t': w, 'n': i, 'o': [{'n': i}, {'n': i + 1}]}, {'t': 'red', 'n': i + 1}]})]), ok)
def kind(name, body): case(f'kinds: {name}', 'POST', '/kinds/_search', {'size': 20, '_source': False, **body}, whole)
for v in (True, False): kind(f'a boolean with several values, {v}', {'query': {'term': {'b': v}}})
for name, q in {'regexp': {'regexp': {'low': 'RED.*'}}, 'query_string, a start': {'query_string': {'query': 'RED*', 'default_field': 'low', 'analyzer': 'standard'}}, 'query_string, a pattern': {'query_string': {'query': 'R?D*', 'default_field': 'low', 'analyzer': 'whitespace'}},
                'query_string, regexp': {'query_string': {'query': '/Red.*/', 'default_field': 'low'}}, 'simple_query_string, a start': {'simple_query_string': {'query': 'RED*', 'fields': ['low'], 'analyzer': 'standard'}}}.items(): kind(name, {'query': q, 'sort': ['i']})
kind('span on match_only_text', {'query': {'span_term': {'m': 'red'}}}); kind('fielddata in docvalue_fields', {'docvalue_fields': ['fd'], 'sort': ['i']})
for name, q in {'range': {'range': {'made': {'gte': 'foxes'}}}, 'prefix': {'prefix': {'made': 'Re'}}, 'terms': {'terms': {'made': ['RED', 'zed']}}}.items(): kind(f'highlight of what a script gives, {name}', {'query': q, 'sort': ['i'], 'highlight': {'fields': {'made': {}}}})
kind('must_not in nested, with inner_hits', {'query': {'nested': {'path': 'a', 'query': {'bool': {'must': [{'match': {'a.t': 'red'}}], 'must_not': [{'nested': {'path': 'a.o', 'query': {'term': {'a.o.n': 1}}, 'inner_hits': {}}}]}}, 'inner_hits': {'name': 'x'}}}})
kind('highlight of optional words in nested', {'query': {'nested': {'path': 'a', 'query': {'bool': {'filter': [{'range': {'a.n': {'gte': 2}}}], 'should': [{'match': {'a.t': 'red fox'}}]}}, 'inner_hits': {'highlight': {'fields': {'a.t': {}}}, 'sort': ['a.n']}}}, 'sort': ['i']})

# ---- a field that is a keyword in one index and a number in the other -----------------------------------------------
for name, type, g in (('mixed-1', 'keyword', ['u', 'v', '1']), ('mixed-2', 'long', [1, 1, 2])):
    case(f'mixed: make {name}', 'PUT', f'/{name}', {'mappings': {'properties': {'g': {'type': type}, 'n': {'type': 'integer'}}}}, ok)
    case(f'mixed: fill {name}', 'POST', f'/{name}/_bulk?refresh=true', lines(*[x for i, v in enumerate(g) for x in ({'index': {'_id': str(i)}}, {'g': v, 'n': i + (10 if type == 'long' else 0)})]), ok)
for low, high in ((0, 5), (10, 15), (0, 15)): case(f'mixed: cardinality from {low} to {high}', 'POST', '/mixed-1,mixed-2/_search', {'size': 0, 'query': {'range': {'n': {'gte': low, 'lte': high}}}, 'aggs': {'x': {'cardinality': {'field': 'g'}}}}, aggs)
for name, a in {'filter': {'filter': {'term': {'g': 'u'}}}, 'filters': {'filters': {'filters': {'a': {'term': {'g': 'v'}}}}}}.items(): case(f'mixed: {name} that one index can\'t do', 'POST', '/mixed-1,mixed-2/_search', {'size': 0, 'aggs': {'x': a}}, lambda r: [r['aggregations'], r['_shards']['failed'], [f['index'] for f in r['_shards']['failures']]])

INDEXES = 'kinds mixed-1 mixed-2 example-products products things things_auto custom strict loose syn ngram copy bad cakes gear usual usual_search quote words places blanks near rides rides-2 dates asked asked-2 asked-3 asked-4 asked-5 asked-6 sv-1 sv-2 sv-3 sv-4 type-dense type-search-as-you-type piped piped-2 piped-3 combos zeros-1 zeros-2 drops drops-2'.split()

def run(c):
    for i in INDEXES: c('DELETE', f'/{i}')
    [c('DELETE', f'/{t}') for t in ('_index_template/sv', '_index_template/sv-stream', '_component_template/sv-common')]; [c('DELETE', f'/_synonyms/{s}') for s in ('things', 'more')]; [c('DELETE', f'/_ingest/pipeline/piped-{p}') for p in ('last', 'a', 'b', 'c')]
    assert c('PUT', P, MAPPING)[0] == 200
    body = ''.join(lines({'index': {'_id': d['id']}}, d) for d in products())
    s, r = c('POST', f'{P}/_bulk?refresh=true', body, NDJSON)
    assert s == 200 and not r['errors'], str(r)[:500]
    out = {}
    for name, method, path, body, get, ctype, _ in CASES:
        s, r = c(method, path, body, ctype)
        if s >= 400: out[name] = {'status': s, 'error': (r.get('error') or r if isinstance(r, dict) else r) or method}; continue
        try: out[name] = {'status': s, 'answer': get(r)}
        except (KeyError, TypeError, IndexError) as e: out[name] = {'status': s, 'answer': f'missing from the response: {e!r}'}
    for i in INDEXES: c('DELETE', f'/{i}')
    return out

SCORES = {'_score', 'max_score', 'score'}
def close(a, b): return isinstance(a, float) and isinstance(b, float) and math.isclose(a, b, rel_tol=2e-5)

def same(a, b):
    if isinstance(a, dict) and isinstance(b, dict):
        if 'ranked' in a and 'ranked' in b: return a['total'] == b['total'] and same_ranking(a['ranked'], b['ranked'])
        return a.keys() == b.keys() and all(k in SCORES and close(a[k], b[k]) or same(a[k], b[k]) for k in a)
    if isinstance(a, list) and isinstance(b, list): return len(a) == len(b) and all(map(same, a, b))
    if isinstance(a, bool) or isinstance(b, bool): return a is b
    if isinstance(a, (int, float)) and isinstance(b, (int, float)): return math.isclose(a, b, rel_tol=1e-6, abs_tol=1e-9)
    return a == b

def same_ranking(a, b):
    """The same records in the same order, with the same scores (to 5 digits)."""
    return len(a) == len(b) and all(x[0] == y[0] and math.isclose(x[1], y[1], rel_tol=2e-5) for x, y in zip(a, b))

def short(v): t = json.dumps(v, ensure_ascii=False); return t if len(t) < 700 else t[:700] + '…'

if __name__ == '__main__':
    a = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    a.add_argument('--record', metavar='HOST:PORT'); a.add_argument('--binary'); a.add_argument('-v', action='store_true', help='show every case')
    a = a.parse_args()
    if a.record:
        host, port = a.record.split(':')
        info = Client(int(port), host)('GET', '/')[1]
        if info.get('name') == 'speir': raise SystemExit('that is Speir, not Elasticsearch')
        out = run(Client(int(port), host))
        for name, *_, supported in CASES:
            if supported is False and out[name]['status'] >= 400: print(f'! Elasticsearch rejects "{name}" too: {short(out[name])}')
        for v in out.values():
            if isinstance(v.get('error'), dict): v['error'] = v['error'].get('type')
        json.dump({'elasticsearch': info['version']['number'], 'answers': out}, GOLDEN.open('w'), indent=0, ensure_ascii=False)
        raise SystemExit(print(f"recorded {len(out)} answers from Elasticsearch {info['version']['number']}"))

    golden = json.loads(GOLDEN.read_text())
    with Server(a.binary) as server: got = run(server.client)
    count = {'same': 0, 'unsupported': 0, 'WRONG': 0}
    for name, *_, supported in CASES:
        want, have = golden['answers'].get(name), got[name]
        failed = have['status'] >= 400
        if supported is False: result = 'unsupported' if 400 <= have['status'] < 500 else 'WRONG'
        elif supported is None: result = 'same' if failed or same(want, have) else 'WRONG'  # stricter than Elasticsearch on purpose
        elif want['status'] != have['status']: result = 'WRONG'
        else: result = 'same' if failed or same(want['answer'], have['answer']) else 'WRONG'
        count[result] += 1
        if result == 'WRONG': print(f'WRONG  {name}\n    Elasticsearch: {short(want)}\n    Speir:         {short(have)}')
        elif a.v: print(f'{result:12} {name}')
    print(f"{count['same']} the same as Elasticsearch {golden['elasticsearch']}, {count['unsupported']} unsupported (clear error), {count['WRONG']} wrong")
    raise SystemExit(count['WRONG'] > 0)
