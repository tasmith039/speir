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
def ordered(r):
    # Elasticsearch returns the largest or smallest possible number for a missing sort value; Speir returns null.
    return [[h['_id'], [None if v in (2**63 - 1, -2**63, 'Infinity', '-Infinity') else v for v in h['sort']]] for h in r['hits']['hits']]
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
query('query_string', {'query_string': {'query': 'title:telescope AND category:Kitchen'}}, supported=False)
query('simple_query_string', {'simple_query_string': {'query': 'telescope + wireless', 'fields': ['description']}}, supported=False)
query('boosting', {'boosting': {'positive': mm, 'negative': {'term': {'category': 'Toys'}}, 'negative_boost': 0.5}}, supported=False)
query('function_score', {'function_score': {'query': mm, 'field_value_factor': {'field': 'rating'}}}, supported=False)
query('script_score', {'script_score': {'query': mm, 'script': {'source': "doc['rating'].value"}}}, supported=False)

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
search('option: window over 10,000', {'from': 9999, 'size': 10}, ok)
search('option: sort by text', {'sort': ['title']}, ok)
search('option: sort by an unmapped field', {'sort': ['nope']}, ok)
search('option: unknown option', {'nope': 1}, ok)
search('option: unknown query', {'query': {'nope': {}}}, ok)
search('option: bad date', {'query': {'range': {'created_at': {'gte': 'yesterday'}}}}, ok)
search('option: bad number', {'query': {'term': {'price': 'cheap'}}}, ok)
search('option: fields', {'query': mm, 'sort': SORT, 'size': 3, 'fields': ['title']}, ok, supported=False)
search('option: highlight', {'query': mm, 'highlight': {'fields': {'title': {}}}}, ok, supported=False)
search('option: collapse', {'query': mm, 'collapse': {'field': 'category'}}, ok, supported=False)
search('option: suggest', {'suggest': {'s': {'text': 'telescpe', 'term': {'field': 'title'}}}}, ok, supported=False)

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
agg('percentiles', {'percentiles': {'field': 'price', 'percents': [50]}}, supported=False)
agg('top_hits', {'top_hits': {'size': 1}}, supported=False)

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
case('doc: POST without an id', 'POST', f'{I}_auto/_doc', {'a': 1}, lambda r: [r['result'], len(r['_id'])])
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
case('doc: _update script', 'POST', f'{I}/_update/3', {'script': {'source': 'ctx._source.n += 5'}}, supported=False)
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
# Elasticsearch remembers a deleted record's version for a minute; Speir starts again at 1.
case('doc: PUT after DELETE', 'PUT', f'{I}/_doc/1', {'n': 1}, lambda r: r['result'])
case('doc: odd id', 'PUT', f'{I}/_doc/a%2Fb%20c%C3%A9', {'n': 1}, written)
shown('odd id', 'a%2Fb%20c%C3%A9')
case('doc: _update_by_query', 'POST', f'{I}/_update_by_query', {'query': {'match_all': {}}}, supported=False)
case('doc: arrays of objects', 'PUT', f'{I}/_doc/30?refresh=true', {'items': [{'sku': 'a', 'qty': 1}, {'sku': 'b', 'qty': 9}]}, written)
finds('arrays of objects are flattened', {'bool': {'must': [{'term': {'items.sku.keyword': 'a'}}, {'term': {'items.qty': 9}}]}})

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
case('api: scroll', 'POST', f'{P}/_search?scroll=1m', {'size': 2}, supported=False)
case('api: point in time', 'POST', f'{P}/_pit?keep_alive=1m', supported=False)
case('api: _aliases', 'POST', '/_aliases', {'actions': [{'add': {'index': 'things', 'alias': 'al'}}]}, supported=False)
case('api: _index_template', 'PUT', '/_index_template/t1', {'index_patterns': ['tt-*'], 'template': {'mappings': {'properties': {'a': {'type': 'keyword'}}}}}, supported=False)
case('api: _reindex', 'POST', '/_reindex', {'source': {'index': 'things'}, 'dest': {'index': 'copy'}}, supported=False)
case('index: synonyms', 'PUT', '/syn', {'settings': {'analysis': {'filter': {'syn': {'type': 'synonym', 'synonyms': ['tv, television']}}, 'analyzer': {'a': {'tokenizer': 'standard', 'filter': ['lowercase', 'syn']}}}}, 'mappings': {'properties': {'t': {'type': 'text', 'analyzer': 'a'}}}}, supported=False)
case('index: edge_ngram', 'PUT', '/ngram', {'settings': {'analysis': {'tokenizer': {'e': {'type': 'edge_ngram', 'min_gram': 2, 'max_gram': 8}}, 'analyzer': {'a': {'tokenizer': 'e'}}}}, 'mappings': {'properties': {'t': {'type': 'text', 'analyzer': 'a'}}}}, supported=False)
for t in ('search_as_you_type', 'completion', 'geo_point', 'dense_vector'): case(f'index: {t} field', 'PUT', f'/type-{t.replace("_", "-")}', {'mappings': {'properties': {'t': {'type': t}}}}, supported=False)

# ---- lists with an order, objects in lists --------------------------------------------------------------------------
# Cakes with layers from the bottom up. `type` and `option` line up, so a search can mix them.
C = '/cakes'
# Easy to miss: things that change the answer without being part of what is searched for.
query('named', {'term': {'brand': {'value': 'Alpha', '_name': 'a'}}}, supported=False)
query('named, further in', {'bool': {'must': [{'match_all': {}}], 'filter': [{'range': {'price': {'gte': 1, '_name': 'b'}}}]}}, supported=False)
agg('a kind it does not have, inside one that finds nothing', {'terms': {'field': 'brand'}, 'aggs': {'y': {'percentiles': {'field': 'price'}}}}, {'match_none': {}}, supported=False)
case('doc: get, not in real time', 'GET', f'{P}/_doc/1?realtime=false', supported=False)
case('doc: mget with a routing', 'POST', f'{P}/_mget', {'docs': [{'_id': '1', 'routing': 'x'}]}, supported=False)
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
cake('intervals, same twice in any order', {'intervals': {'type': {'all_of': {'intervals': [word('cake'), word('cake')]}}}}, supported=False)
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
cake('nested, scored', {'nested': {'path': 'parts', 'query': key('color')}}, supported=False)
cake('nested with intervals', {'bool': {'filter': [part(key('color')), {'intervals': {'type': order(word('cake'), word('glaze'))}}], 'must': [{'match': {'names': 'velvet'}}]}})
cake('terms on days', {'terms': {'day': ['2026-02-12', '2026-03']}})
cake('range, number and text', {'range': {'day': {'gte': 0, 'lt': '2026-02'}}})
cake('at least 0 of one', {'bool': {'should': [{'term': {'id': 5}}], 'minimum_should_match': 0}})
buckets = {t: {'intervals': {'type': order(word('cake'), word(t))}} for t in ('filling', 'glaze', 'crunch')}
for name, q in (('all', {'match_all': {}}), ('some', part(key('color'))['nested'])): case(f'cakes: buckets of layers, {name}', 'POST', f'{C}/_search', {'size': 0, 'query': q if 'match_all' in q else {'bool': {'filter': [{'nested': q}]}}, 'aggs': {'x': {'filters': {'filters': {**buckets, 'plum': part({'term': {'parts.word': 'plum'}})}}, 'aggs': {'last': {'max': {'field': 'id'}}}}, 'y': {'filters': {'filters': buckets}}}}, aggs)
case('cakes: sort on a nested field', 'POST', f'{C}/_search', {'sort': ['parts.n']}, supported=False)
case('cakes: nested aggregation', 'POST', f'{C}/_search', {'aggs': {'x': {'nested': {'path': 'parts'}}}}, supported=False)

# The ten searches in examples/, as if today were 22 December 2026.
E = f'/{examples.INDEX}'
case('index: examples', 'PUT', E, examples.MAPPING)
case('doc: examples', 'POST', f'{E}/_bulk?refresh=true', lines(*examples.records(dt.datetime(2026, 12, 22, 12, tzinfo=dt.timezone.utc))), bulk, NDJSON)
for name in examples.SEARCHES:
    body = json.loads((ROOT / f'examples/{name}.json').read_text().replace('"now-', '"2026-12-22T12:00:00Z||-'))
    case(f'example: {name}', 'POST', f'{E}/_search', body, lambda r: [total(r), [[h['_id'], h['_score'], h.get('sort')] for h in r['hits']['hits']], r.get('aggregations')])
case('index: DELETE', 'DELETE', I)
case('index: DELETE missing', 'DELETE', I)

# ---- running and comparing ------------------------------------------------------------------------------------------
INDEXES = 'example-products products things things_auto custom strict loose syn ngram copy bad cakes'.split() + ['type-' + t for t in 'search-as-you-type completion geo-point dense-vector'.split()]

def run(c):
    for i in INDEXES: c('DELETE', f'/{i}')
    c('DELETE', '/_index_template/t1')
    assert c('PUT', P, MAPPING)[0] == 200
    body = ''.join(lines({'index': {'_id': d['id']}}, d) for d in products())
    s, r = c('POST', f'{P}/_bulk?refresh=true', body, NDJSON)
    assert s == 200 and not r['errors'], str(r)[:500]
    out = {}
    for name, method, path, body, get, ctype, _ in CASES:
        s, r = c(method, path, body, ctype)
        if s >= 400: out[name] = {'status': s, 'error': (r.get('error') if isinstance(r, dict) else r) or method}; continue
        try: out[name] = {'status': s, 'answer': get(r)}
        except (KeyError, TypeError, IndexError) as e: out[name] = {'status': s, 'answer': f'missing from the response: {e!r}'}
    for i in INDEXES: c('DELETE', f'/{i}')
    return out

def same(a, b):
    if isinstance(a, dict) and isinstance(b, dict):
        if 'ranked' in a and 'ranked' in b: return a['total'] == b['total'] and same_ranking(a['ranked'], b['ranked'])
        return a.keys() == b.keys() and all(same(a[k], b[k]) for k in a)
    if isinstance(a, list) and isinstance(b, list): return len(a) == len(b) and all(map(same, a, b))
    if isinstance(a, bool) or isinstance(b, bool): return a is b
    if isinstance(a, (int, float)) and isinstance(b, (int, float)): return math.isclose(a, b, rel_tol=1e-6, abs_tol=1e-9)
    return a == b

def same_ranking(a, b):
    """The same records in the same order, with the same scores (to 5 digits)."""
    return len(a) == len(b) and all(x[0] == y[0] and math.isclose(x[1], y[1], rel_tol=1e-5) for x, y in zip(a, b))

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
