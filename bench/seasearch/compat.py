#!/usr/bin/env python3
"""Send identical Elasticsearch requests to Elasticsearch and SeaSearch and compare the answers."""
import json, sys, time
sys.path.insert(0, __file__.rsplit('/', 2)[0])
from bench import Client, ENG, IDX
es, ss = Client(ENG['es']), Client(ENG['ss'])
ND = 'application/x-ndjson'
def both(m, p, b=None, ct='application/json'): return es.req(m, p, b, ct, timeout=60), ss.req(m, '/es' + p, b, ct, timeout=60)
def total(r):
    t = r.get('hits', {}).get('total') if isinstance(r, dict) else None
    return t.get('value') if isinstance(t, dict) else t
def ids(r): return [h['_id'] for h in r['hits']['hits']]
def buckets(a):
    """Comparable form of an aggregation result."""
    if isinstance(a, dict):
        if 'buckets' in a:
            bs = a['buckets']; bs = bs.items() if isinstance(bs, dict) else [(b.get('key_as_string') or b.get('key'), b) for b in bs]
            return [(str(k)[:19].removesuffix('.0'), b.get('doc_count'), {n: buckets(v) for n, v in b.items() if isinstance(v, dict)}) for k, b in bs]
        return {k: (round(v, 2) if isinstance(v, float) else v) for k, v in a.items() if k in ('value', 'min', 'max', 'avg', 'sum', 'count', 'doc_count')}
    return a
rows = []
def row(group, name, ok, note=''): rows.append((group, name, ok, note)); print(f"{'OK  ' if ok is True else 'DIFF' if ok == 'diff' else 'FAIL'}  {group:9} {name:34} {note}", flush=True)
def err(r): return f'HTTP {r[0]} ' + (json.dumps(r[1]) if not isinstance(r[1], str) else r[1])[:150]

mm = {'multi_match': {'query': 'telescope', 'fields': ['title', 'description']}}
Q = {
    'match_all': {'match_all': {}}, 'match': {'match': {'title': 'wireless keyboard'}},
    'match operator and': {'match': {'description': {'query': 'wireless keyboard', 'operator': 'and'}}},
    'match minimum_should_match': {'match': {'description': {'query': 'wireless keyboard bluetooth', 'minimum_should_match': 2}}},
    'match fuzziness 1': {'match': {'title': {'query': 'telescpe', 'fuzziness': 1}}}, 'match fuzziness AUTO': {'match': {'title': {'query': 'telescpe', 'fuzziness': 'AUTO'}}},
    'multi_match': mm, 'multi_match boosts (title^3)': {'multi_match': {'query': 'telescope', 'fields': ['title^3', 'description']}}, 'multi_match cross_fields': {'multi_match': {'query': 'telescope keyboard', 'type': 'cross_fields', 'operator': 'and', 'fields': ['title', 'description']}},
    'multi_match bool_prefix': {'multi_match': {'query': 'mechanical key', 'type': 'bool_prefix', 'fields': ['title', 'description']}},
    'match_phrase': {'match_phrase': {'description': 'wireless keyboard'}}, 'match_phrase_prefix': {'match_phrase_prefix': {'title': 'wireless key'}},
    'match_bool_prefix': {'match_bool_prefix': {'title': 'wireless key'}},
    'term keyword': {'term': {'category': 'Kitchen'}}, 'term {value}': {'term': {'category': {'value': 'Kitchen'}}}, 'term boolean': {'term': {'in_stock': True}}, 'term number': {'term': {'rating': 4.5}},
    'terms': {'terms': {'category': ['Kitchen', 'Toys']}}, 'range number': {'range': {'price': {'gte': 10, 'lt': 20}}},
    'range date': {'range': {'created_at': {'gte': '2023-01-01T00:00:00Z', 'lt': '2024-01-01T00:00:00Z'}}}, 'range date short format': {'range': {'created_at': {'gte': '2023-01-01', 'lt': '2024-01-01'}}},
    'range date math (now-)': {'range': {'created_at': {'gte': 'now-2y'}}},
    'prefix': {'prefix': {'title': {'value': 'tele'}}}, 'wildcard': {'wildcard': {'title': {'value': 'tel*pe'}}}, 'regexp': {'regexp': {'title': {'value': 'teles.*'}}}, 'fuzzy': {'fuzzy': {'title': {'value': 'telescpe', 'fuzziness': 1}}},
    'exists': {'exists': {'field': 'brand'}}, 'ids': {'ids': {'values': ['1', '2', '3']}},
    'query_string': {'query_string': {'query': 'title:telescope AND category:Kitchen'}}, 'simple_query_string': {'simple_query_string': {'query': 'telescope + wireless', 'fields': ['description']}},
    'bool must/filter/must_not/should': {'bool': {'must': [mm], 'filter': [{'term': {'in_stock': True}}], 'must_not': [{'term': {'category': 'Toys'}}], 'should': [{'term': {'category': 'Books'}}]}},
    'constant_score': {'constant_score': {'filter': {'term': {'category': 'Toys'}}}}, 'boosting': {'boosting': {'positive': mm, 'negative': {'term': {'category': 'Toys'}}, 'negative_boost': 0.5}},
    'dis_max': {'dis_max': {'queries': [{'match': {'title': 'telescope'}}, {'match': {'description': 'telescope'}}]}},
    'function_score': {'function_score': {'query': mm, 'field_value_factor': {'field': 'rating'}}}, 'script_score': {'script_score': {'query': mm, 'script': {'source': "doc['rating'].value"}}},
}
for name, q in Q.items():
    e, s = both('POST', f'/{IDX}/_search', {'size': 0, 'track_total_hits': True, 'query': q})
    if e[0] != 200: row('query', name, False, 'test itself invalid: ' + err(e)); continue
    if s[0] != 200 or (isinstance(s[1], dict) and s[1].get('error')): row('query', name, False, err(s)); continue
    a, b = total(e[1]), total(s[1]); row('query', name, True if a == b else 'diff', f'{a} hits' if a == b else f'ES {a} hits, SeaSearch {b}')

# Search options
def opt(name, body, get, group='option'):
    e, s = both('POST', f'/{IDX}/_search', body)
    if e[0] != 200: return row(group, name, False, 'test itself invalid: ' + err(e))
    if s[0] != 200 or (isinstance(s[1], dict) and s[1].get('error')): return row(group, name, False, err(s))
    try: a = get(e[1])
    except Exception as x: return row(group, name, False, f'test itself invalid: {x!r}')
    try: b = get(s[1])
    except Exception as x: return row(group, name, False, f'missing from the response ({x!r})')
    row(group, name, True if a == b else 'diff', '' if a == b else f'ES {json.dumps(a)[:130]} | SeaSearch {json.dumps(b)[:130]}')
SORT = [{'price': 'asc'}, {'id': 'asc'}]
opt('sort + from/size', {'query': mm, 'sort': SORT, 'from': 20, 'size': 10}, ids)
opt('sort by date', {'query': mm, 'sort': [{'created_at': {'order': 'desc'}}, {'id': 'asc'}], 'size': 10}, ids)
f = es.req('POST', f'/{IDX}/_search', {'query': mm, 'sort': SORT, 'size': 5})[1]['hits']['hits'][-1]['sort']
opt('search_after paging', {'query': mm, 'sort': SORT, 'size': 5, 'search_after': f}, ids)
opt('_source includes', {'query': mm, 'sort': SORT, 'size': 3, '_source': ['title', 'price']}, lambda r: [sorted(h['_source']) for h in r['hits']['hits']])
opt('fields', {'query': mm, 'sort': SORT, 'size': 3, '_source': False, 'fields': ['title']}, lambda r: [h['fields']['title'] for h in r['hits']['hits']])
opt('highlight', {'query': {'match': {'title': 'telescope'}}, 'sort': SORT, 'size': 3, 'highlight': {'fields': {'title': {}}}}, lambda r: [h['highlight']['title'] for h in r['hits']['hits']])
opt('collapse', {'query': mm, 'sort': SORT, 'size': 5, 'collapse': {'field': 'category'}}, ids)
opt('post_filter', {'query': mm, 'track_total_hits': True, 'post_filter': {'term': {'category': 'Toys'}}}, total)
a, b = both('POST', f'/{IDX}/_search', {'query': mm, 'size': 10}); n = len(set(ids(a[1])) & set(ids(b[1]))); row('option', 'relevance: same top 10', True if n >= 7 else 'diff', f'{n} of 10 shared')
opt('typo suggester (suggest)', {'size': 0, 'suggest': {'s': {'text': 'telescpe', 'term': {'field': 'title'}}}}, lambda r: [o['text'] for o in r['suggest']['s'][0]['options']][:1])
# Aggregations
R = {'range': {'price': {'gte': 10, 'lt': 60}}}
for name, a in {
    'terms': {'terms': {'field': 'category', 'size': 10}}, 'terms on array': {'terms': {'field': 'tags', 'size': 10}},
    'terms + avg sub-agg': {'terms': {'field': 'category', 'size': 5}, 'aggs': {'p': {'avg': {'field': 'price'}}}},
    'avg': {'avg': {'field': 'price'}}, 'min': {'min': {'field': 'price'}}, 'max': {'max': {'field': 'price'}}, 'sum': {'sum': {'field': 'rating'}}, 'stats': {'stats': {'field': 'price'}},
    'cardinality': {'cardinality': {'field': 'category'}}, 'range': {'range': {'field': 'price', 'ranges': [{'to': 20}, {'from': 20, 'to': 40}, {'from': 40}]}},
    'histogram': {'histogram': {'field': 'price', 'interval': 10}}, 'date_histogram (month)': {'date_histogram': {'field': 'created_at', 'calendar_interval': 'month'}},
    'filter agg': {'filter': {'term': {'in_stock': True}}}, 'filters agg': {'filters': {'filters': {'a': {'term': {'category': 'Toys'}}, 'b': {'term': {'category': 'Books'}}}}}, 'percentiles': {'percentiles': {'field': 'price', 'percents': [50]}}, 'top_hits': {'top_hits': {'size': 1}},
}.items(): opt(name, {'size': 0, 'query': R, 'aggs': {'x': a}}, lambda r: buckets(r['aggregations']['x']), 'agg')

# Document and index operations on a small index
I = 'compat'; es.req('DELETE', f'/{I}'); ss.req('DELETE', f'/api/index/{I}')
def op(group, name, m, p, b=None, ct='application/json', get=lambda s, r: s < 300):
    e, s = both(m, p, b, ct)
    try: a = get(*e)
    except Exception as x: a = repr(x)
    try: v = get(*s)
    except Exception as x: v = f'bad response {x!r}'
    if a is False or (isinstance(a, str) and 'Error' in a): return row(group, name, False, 'TEST INVALID ' + err(e))
    row(group, name, True if a == v else ('diff' if s[0] < 300 else False), '' if a == v else f'ES {a} | SeaSearch {v} ' + err(s)[:110])
def settle(): both('POST', f'/{I}/_refresh'); time.sleep(1.5)
srch = lambda s, r: total(r)
op('index', 'create with mapping', 'PUT', f'/{I}', {'mappings': {'properties': {'name': {'type': 'text', 'fields': {'raw': {'type': 'keyword'}}}, 'n': {'type': 'integer'}, 'items': {'type': 'nested', 'properties': {'sku': {'type': 'keyword'}, 'qty': {'type': 'integer'}}}, 'addr': {'properties': {'city': {'type': 'keyword'}}}}}})
op('index', 'HEAD index exists', 'HEAD', f'/{I}'); op('index', 'HEAD missing index -> 404', 'HEAD', '/nope', get=lambda s, r: s)
op('index', 'GET index', 'GET', f'/{I}'); op('index', 'GET mapping', 'GET', f'/{I}/_mapping', get=lambda s, r: sorted(r[I]['mappings']['properties']))
op('doc', 'PUT _doc/id', 'PUT', f'/{I}/_doc/1', {'name': 'Red Lamp', 'n': 1, 'items': [{'sku': 'a', 'qty': 1}, {'sku': 'b', 'qty': 9}], 'addr': {'city': 'Oslo'}})
op('doc', 'PUT ?refresh=true, visible at once', 'PUT', f'/{I}/_doc/2?refresh=true', {'name': 'Blue Lamp', 'n': 2, 'addr': {'city': 'Rome'}})
op('doc', '  ...search immediately', 'POST', f'/{I}/_search', {'track_total_hits': True, 'query': {'match_all': {}}}, get=srch)
settle()
op('doc', 'GET _doc/id', 'GET', f'/{I}/_doc/1', get=lambda s, r: r['_source']['name']); op('doc', 'GET missing doc -> 404', 'GET', f'/{I}/_doc/99', get=lambda s, r: s)
op('doc', '_mget', 'POST', f'/{I}/_mget', {'ids': ['1', '2']}, get=lambda s, r: len(r['docs'])); op('doc', '_create existing -> 409', 'PUT', f'/{I}/_create/32', {'name': 'x'}, get=lambda s, r: s)
both('PUT', f'/{I}/_doc/30', {'name': 'Upd', 'n': 1}); both('PUT', f'/{I}/_doc/31', {'name': 'Scr', 'n': 1}); both('PUT', f'/{I}/_doc/32', {'name': 'Cre', 'n': 1}); settle()
op('doc', '_update partial (status only)', 'POST', f'/{I}/_update/30', {'doc': {'n': 22}}); settle()
op('doc', '  ...keeps the other fields', 'POST', f'/{I}/_search', {'query': {'ids': {'values': ['30']}}}, get=lambda s, r: r['hits']['hits'][0]['_source'])
op('doc', '_update with upsert', 'POST', f'/{I}/_update/3', {'doc': {'n': 3}, 'doc_as_upsert': True}); op('doc', '_update with script', 'POST', f'/{I}/_update/31', {'script': {'source': 'ctx._source.n += 5'}}); settle(); op('doc', '  ...script result', 'POST', f'/{I}/_search', {'query': {'ids': {'values': ['31']}}}, get=lambda s, r: r['hits']['hits'][0]['_source'])
op('doc', '_bulk index/update/delete', 'POST', f'/{I}/_bulk', ''.join('{"%s":{"_index":"compat","_id":"%s"}}\n%s' % t for t in [('index', 10, '{"name":"Green Desk","n":10}\n'), ('index', 11, '{"name":"Oak Desk","n":11}\n'), ('update', 10, '{"doc":{"n":100}}\n'), ('delete', 11, '')]), ND, get=lambda s, r: (s, r['errors'], len(r['items']))); settle()
op('doc', '_bulk delete, index only in URL', 'POST', f'/{I}/_bulk', '{"delete":{"_id":"12"}}\n', ND)
op('doc', '  ...bulk partial update result', 'POST', f'/{I}/_search', {'query': {'ids': {'values': ['10']}}}, get=lambda s, r: r['hits']['hits'][0]['_source'])
op('doc', '  ...bulk delete result', 'POST', f'/{I}/_search', {'query': {'ids': {'values': ['11']}}, 'track_total_hits': True}, get=srch)
op('doc', 'sub-field name.raw', 'POST', f'/{I}/_search', {'track_total_hits': True, 'query': {'term': {'name.raw': 'Red Lamp'}}}, get=srch)
op('doc', 'object field addr.city', 'POST', f'/{I}/_search', {'track_total_hits': True, 'query': {'term': {'addr.city': 'Oslo'}}}, get=srch)
op('doc', 'nested query', 'POST', f'/{I}/_search', {'track_total_hits': True, 'query': {'nested': {'path': 'items', 'query': {'bool': {'must': [{'term': {'items.sku': 'a'}}, {'term': {'items.qty': 9}}]}}}}}, get=srch)
op('doc', 'new field added on the fly', 'PUT', f'/{I}/_doc/20', {'name': 'New', 'colour': 'teal green', 'weight': 1.5}); settle()
op('doc', '  ...and searchable', 'POST', f'/{I}/_search', {'track_total_hits': True, 'query': {'match': {'colour': 'teal'}}}, get=srch)
op('doc', '  ...dynamic colour.keyword', 'POST', f'/{I}/_search', {'track_total_hits': True, 'query': {'term': {'colour.keyword': 'teal green'}}}, get=srch)
op('doc', '_delete_by_query', 'POST', f'/{I}/_delete_by_query', {'query': {'match': {'name': 'blue'}}}, get=lambda s, r: r['deleted']); op('doc', '_update_by_query', 'POST', f'/{I}/_update_by_query?conflicts=proceed', {'query': {'match_all': {}}})
op('doc', 'DELETE _doc', 'DELETE', f'/{I}/_doc/1'); op('api', '_count', 'POST', f'/{IDX}/_count', {'query': {'term': {'category': 'Toys'}}}, get=lambda s, r: r['count'])
op('api', 'GET _search with body', 'GET', f'/{IDX}/_search', {'track_total_hits': True, 'query': {'term': {'category': 'Toys'}}}, get=srch)
op('api', '_msearch', 'POST', f'/{IDX}/_msearch', '{}\n{"size":0,"track_total_hits":true,"query":{"term":{"category":"Toys"}}}\n{}\n{"size":0,"track_total_hits":true,"query":{"term":{"category":"Books"}}}\n', ND, get=lambda s, r: [total(x) for x in r['responses']])
op('api', '_analyze', 'POST', '/_analyze', {'analyzer': 'standard', 'text': 'Red Lamps'}, get=lambda s, r: [t['token'] for t in r['tokens']]); op('api', '_analyze english (stemming)', 'POST', '/_analyze', {'analyzer': 'english', 'text': 'Red Lamps'}, get=lambda s, r: [t['token'] for t in r['tokens']])
op('api', 'scroll', 'POST', f'/{IDX}/_search?scroll=1m', {'size': 2}, get=lambda s, r: '_scroll_id' in r); op('api', 'point in time', 'POST', f'/{IDX}/_pit?keep_alive=1m')
op('api', '_aliases add', 'POST', '/_aliases', {'actions': [{'add': {'index': I, 'alias': 'al'}}]}); op('api', 'search through alias', 'POST', '/al/_search', {'query': {'match_all': {}}}, get=lambda s, r: s)
op('api', '_index_template', 'PUT', '/_index_template/t1', {'index_patterns': ['tt-*'], 'template': {'mappings': {'properties': {'a': {'type': 'keyword'}}}}}); op('api', '_cluster/health', 'GET', '/_cluster/health'); op('api', '_cat/indices', 'GET', '/_cat/indices'); op('api', '_reindex', 'POST', '/_reindex', {'source': {'index': I}, 'dest': {'index': 'compat2'}})
op('index', 'custom synonym analyzer', 'PUT', '/compatsyn', {'settings': {'analysis': {'filter': {'syn': {'type': 'synonym', 'synonyms': ['tv, television']}}, 'analyzer': {'a': {'tokenizer': 'standard', 'filter': ['lowercase', 'syn']}}}}, 'mappings': {'properties': {'t': {'type': 'text', 'analyzer': 'a'}}}})
op('index', 'edge_ngram analyzer', 'PUT', '/compatng', {'settings': {'analysis': {'tokenizer': {'e': {'type': 'edge_ngram', 'min_gram': 2, 'max_gram': 8, 'token_chars': ['letter']}}, 'analyzer': {'a': {'tokenizer': 'e', 'filter': ['lowercase']}}}}, 'mappings': {'properties': {'t': {'type': 'text', 'analyzer': 'a'}}}})
op('index', 'search_as_you_type field', 'PUT', '/compatsayt', {'mappings': {'properties': {'t': {'type': 'search_as_you_type'}}}}); op('index', 'completion field', 'PUT', '/compatcomp', {'mappings': {'properties': {'t': {'type': 'completion'}}}}); op('index', 'geo_point field', 'PUT', '/compatgeo', {'mappings': {'properties': {'t': {'type': 'geo_point'}}}})
op('index', 'DELETE index', 'DELETE', f'/{I}')
g = {}
for a, _, ok, _ in rows: d = g.setdefault(a, [0, 0, 0]); d[0 if ok is True else 1 if ok == 'diff' else 2] += 1
print('\nsame / different answer / unsupported:', g, ' total', [sum(v[i] for v in g.values()) for i in range(3)])
