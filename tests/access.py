#!/usr/bin/env python3
"""Check that an API key gives away nothing about the records it can't see: every request that can read, on random records.

The answers with a key must be the same, byte for byte apart from the time taken, as those of a server that never had the
hidden records. Only scores may differ, because how rare a word is counts every record, as in Elasticsearch.
"""
import base64, http.client, json, random, sys
from server import Server

R = random.Random(int(sys.argv[1]) if len(sys.argv) > 1 else 1)
WORDS = 'budget contract invoice lunch merger payroll picnic report salary travel'.split()
PEOPLE = ['ann', 'bob', 'cat', 'dan']
MAPPING = {'mappings': {'properties': {'title': {'type': 'text'}, 'readers': {'type': 'keyword'}, 'team': {'type': 'keyword'}, 'size': {'type': 'integer'}, 'sent': {'type': 'date'}}}}
ADMIN = 'Basic ' + base64.b64encode(b'elastic:secret').decode()


def call(server, auth, method, path, body=None):
    c = getattr(server, 'line', None) or http.client.HTTPConnection('127.0.0.1', server.port, timeout=30); server.line = c
    data = body if isinstance(body, str) or body is None else json.dumps(body)
    c.request(method, path, data, {'Content-Type': 'application/json', **({'Authorization': auth} if auth else {})})
    r = c.getresponse(); raw = r.read().decode()
    if r.status == 401: server.line = None # That ends the connection: the server doesn't read what a stranger sends.
    try: return r.status, json.loads(raw)
    except ValueError: return r.status, raw

def key(server, name, indices, **more):
    status, made = call(server, ADMIN, 'POST', '/_security/api_key', {'name': name, 'role_descriptors': {'r': {'indices': indices}}, **more})
    assert status == 200, made
    return 'ApiKey ' + made['encoded'], made['id']

def plain(answer):
    """Without what may differ: times, scores and the numbers of writes."""
    if isinstance(answer, dict): return {k: plain(v) for k, v in answer.items() if k not in ('took', '_score', 'max_score', '_seq_no', 'score')}
    return [plain(v) for v in answer] if isinstance(answer, (list, tuple)) else answer

def record(): return {'title': ' '.join(R.sample(WORDS, 3)), 'readers': R.sample(PEOPLE, R.randint(0, 3)), 'team': R.choice(['x', 'y']), 'size': R.randint(1, 50), 'sent': f'2026-0{R.randint(1, 9)}-11'}

def queries():
    word = R.choice(WORDS)
    some = [None, {'match_all': {}}, {'match': {'title': word}}, {'match': {'title': {'query': word[:-1], 'fuzziness': 'AUTO'}}}, {'term': {'team': 'x'}}, {'range': {'size': {'gte': R.randint(1, 50)}}},
            {'bool': {'should': [{'match': {'title': word}}, {'match_all': {}}]}}, {'bool': {'must_not': [{'term': {'team': 'x'}}]}}, {'bool': {'must_not': [{'match_all': {}}]}}, {'ids': {'values': [str(i) for i in range(0, 300, 7)]}},
            {'constant_score': {'filter': {'exists': {'field': 'readers'}}}}, {'dis_max': {'queries': [{'match': {'title': word}}, {'term': {'readers': R.choice(PEOPLE)}}]}}, {'wildcard': {'readers': '*'}}, {'terms': {'readers': PEOPLE}}]
    for q in some:
        yield 'POST', '_count', {'query': q} if q else {}
        body = {'size': R.choice([0, 5, 400]), 'sort': [{'size': 'desc'}, {'number': 'asc'}], 'aggs': {'who': {'terms': {'field': 'readers', 'size': 9}, 'aggs': {'most': {'max': {'field': 'size'}}}}, 'n': {'cardinality': {'field': 'size'}}, 'none': {'missing': {'field': 'readers'}}, 'f': {'filters': {'filters': {'x': {'term': {'team': 'x'}}, 'all': {'match_all': {}}}}}, 's': {'stats': {'field': 'size'}}, 'm': {'date_histogram': {'field': 'sent', 'calendar_interval': 'month'}}}, **({'query': q} if q else {})}
        yield 'POST', '_search', body
        yield 'POST', '_search', {**body, 'post_filter': {'term': {'readers': R.choice(PEOPLE)}}}
        yield 'POST', '_search', {**body, 'size': 3, 'search_after': [R.randint(1, 50), '']}
        yield 'POST', '_msearch', '{}\n' + json.dumps(body) + '\n'


with Server(env={'SPEIR_PASSWORD': 'secret'}) as all_records, Server(env={'SPEIR_PASSWORD': 'secret'}) as only_visible:
    MAPPING['mappings']['properties']['number'] = {'type': 'keyword'}
    records = {str(i): {**record(), 'number': f'{i:04}'} for i in range(300)}
    sees = lambda r: 'ann' in r['readers'] and r['team'] == 'x'
    limit = {'bool': {'filter': [{'term': {'readers': 'ann'}}, {'term': {'team': 'x'}}]}}
    for s, those in ((all_records, records), (only_visible, {i: r for i, r in records.items() if sees(r)})):
        made = call(s, ADMIN, 'PUT', '/mail', MAPPING); assert made[0] == 200, made
        lines = ''.join(json.dumps({'index': {'_id': i}}) + '\n' + json.dumps(r) + '\n' for i, r in those.items())
        assert not call(s, ADMIN, 'POST', '/mail/_bulk?refresh=true', lines)[1]['errors']
    hidden = [i for i, r in records.items() if not sees(r)]; visible = [i for i, r in records.items() if sees(r)]
    ann, ann_id = key(all_records, 'ann', [{'names': 'mail', 'privileges': ['read'], 'query': limit}])
    compared = 0
    for _ in range(15):
        for method, path, body in queries():
            got, want = call(all_records, ann, method, f'/mail/{path}', body), call(only_visible, ADMIN, method, f'/mail/{path}', body)
            assert plain(got) == plain(want) and want[0] == 200, (path, body, got, want); compared += 1
    # One record at a time, in every way there is.
    for i in R.sample(hidden, 30) + R.sample(visible, 10) + ['nope']:
        for method, path, body in (('GET', f'_doc/{i}', None), ('HEAD', f'_doc/{i}', None), ('GET', f'_source/{i}', None), ('GET', f'_doc/{i}?_source=title', None), ('POST', '_mget', {'ids': [i, 'nope']}), ('POST', '_mget', {'docs': [{'_id': i}]})):
            got, want = call(all_records, ann, method, f'/mail/{path}', body), call(only_visible, ADMIN, method, f'/mail/{path}', body)
            assert plain(got) == plain(want), (path, got, want); compared += 1
    # A record that stops being visible is gone at once, before the next refresh, and never comes back as it was.
    for i in visible[:10]:
        assert call(all_records, ann, 'GET', f'/mail/_doc/{i}')[0] == 200
        call(all_records, ADMIN, 'POST', f'/mail/_update/{i}', {'doc': {'readers': ['bob'], 'title': 'now secret'}})
        assert call(all_records, ann, 'GET', f'/mail/_doc/{i}')[0] == 404
    # Everything else is refused, also for indexes that don't exist, without saying so.
    call(all_records, ADMIN, 'PUT', '/other/_doc/1?refresh=true', {'a': 1})
    bulk = '{"index":{"_index":"mail","_id":"%s"}}\n{"a":1}\n' % hidden[0]
    refused = [('PUT', '/mail/_doc/1', {}), ('POST', '/mail/_doc', {}), ('PUT', '/mail/_create/zz', {}), ('POST', f'/mail/_update/{hidden[0]}', {'doc': {}}), ('DELETE', f'/mail/_doc/{hidden[0]}', None), ('POST', '/mail/_delete_by_query', {'query': {'match_all': {}}}),
               ('GET', '/mail', None), ('HEAD', '/mail', None), ('GET', '/mail/_mapping', None), ('PUT', '/mail/_mapping', {'properties': {}}), ('GET', '/mail/_settings', None), ('PUT', '/mail/_settings', {}), ('DELETE', '/mail', None), ('PUT', '/new', None), ('POST', '/mail/_refresh', None), ('POST', '/_refresh', None),
               ('GET', '/mail/_analyze', {'text': 'x', 'field': 'title'}), ('GET', '/_ingest/pipeline', None), ('GET', '/_security/api_key', None), ('POST', '/_security/api_key', {'name': 'x'}), ('DELETE', '/_security/api_key', {'ids': [ann_id]})]
    refused += [(m, f'/{i}/{rest}', b) for i in ('other', 'missing') for m, rest, b in (('POST', '_search', {}), ('POST', '_count', {}), ('GET', '_doc/1', None), ('GET', '_source/1', None), ('GET', '_mapping', None))]
    for method, path, body in refused:
        status, r = call(all_records, ann, method, path, body); assert status == 403, (method, path, status, r)
    for path, body in (('/_bulk', bulk), ('/mail/_bulk', bulk)): items = call(all_records, ann, 'POST', path, body)[1]; assert items['errors'] and items['items'][0]['index']['status'] == 403, items
    for name in ('other', 'missing'):
        assert call(all_records, ann, 'POST', '/mail/_msearch', json.dumps({'index': name}) + '\n{}\n')[1]['responses'][0]['status'] == 403
        assert call(all_records, ann, 'POST', '/mail/_mget', {'docs': [{'_index': name, '_id': '1'}]})[1]['docs'][0]['error']['type'] == 'security_exception'
    assert call(all_records, ann, 'GET', '/_cat/indices?format=json') == (200, [])
    assert call(all_records, ann, 'GET', '/_security/_authenticate')[1]['api_key']['id'] == ann_id
    # Keys that write, and keys that end.
    writer, _ = key(all_records, 'writer', [{'names': ['log-*'], 'privileges': ['write', 'create_index']}])
    assert call(all_records, writer, 'PUT', '/log-1/_doc/1?refresh=true', {'a': 1})[0] == 201 and call(all_records, writer, 'POST', '/log-1/_refresh')[0] == 200
    assert call(all_records, writer, 'GET', '/log-1/_doc/1')[0] == 403 and call(all_records, writer, 'PUT', '/logs/_doc/1', {})[0] == 403 and call(all_records, writer, 'POST', '/log-1/_delete_by_query', {'query': {'match_all': {}}})[0] == 403
    both, _ = key(all_records, 'both', [{'names': 'mail', 'privileges': ['read'], 'query': limit}, {'names': '*', 'privileges': ['write']}])
    assert call(all_records, both, 'PUT', '/mail/_doc/1', {})[0] == 403 and call(all_records, both, 'PUT', '/log-1/_doc/2', {})[0] == 201
    short, _ = key(all_records, 'short', [{'names': '*', 'privileges': ['read']}], expiration='300ms')
    import time; assert call(all_records, short, 'POST', '/mail/_count', {})[0] == 200; time.sleep(.4); assert call(all_records, short, 'POST', '/mail/_count', {})[0] == 401
    assert call(all_records, ADMIN, 'POST', '/_security/api_key', {'name': 'bad', 'role_descriptors': {'r': {'indices': [{'names': 'mail', 'privileges': ['read'], 'query': {'nope': {}}}]}}})[0] == 400
    for auth in ('ApiKey', 'ApiKey ', 'ApiKey x', 'ApiKey ' + base64.b64encode(f'{ann_id}:wrong'.encode()).decode(), ann[:-8] + 'AAAAAAA=', 'Basic eDp5', 'Bearer x', '', None):
        assert call(all_records, auth, 'POST', '/mail/_count', {})[0] == 401, auth
    # They survive a restart, and only as hashes. Without a password the server won't start.
    saved = open(f'{all_records.dir}/data/_keys.json').read(); secret = base64.b64decode(ann.split()[1]).decode().split(':')[1]; assert secret not in saved and 'ann' in saved
    all_records.stop(); all_records.line = None; all_records.start(); assert call(all_records, ann, 'POST', '/mail/_count', {})[0] == 200
    assert call(all_records, ADMIN, 'DELETE', '/_security/api_key', {'ids': [ann_id]})[1]['invalidated_api_keys'] == [ann_id]
    assert call(all_records, ann, 'POST', '/mail/_count', {})[0] == 401
    all_records.stop(); all_records.env = {}; all_records.launch(); assert all_records.process.wait(10) == 1
print(f'{compared} answers the same as without the hidden records, {len(refused)} requests refused')
