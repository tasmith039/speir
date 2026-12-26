#!/usr/bin/env python3
"""How close Speir is to a drop-in replacement, measured with Elasticsearch's own REST tests.

    uv run --no-project --with pyyaml tests/parity.py              the totals, by area
    uv run --no-project --with pyyaml tests/parity.py --why        what the refused ones ask for, most common first
    uv run --no-project --with pyyaml tests/parity.py --differs    the ones with another answer than Elasticsearch
    uv run --no-project --with pyyaml tests/parity.py search/30    only the files with this in their path

The tests belong to Elastic and aren't part of this repository. They're downloaded to target/ the first time (20 MB).
"""
import argparse, collections, json, pathlib, re, subprocess, sys, threading, urllib.parse
from concurrent.futures import ThreadPoolExecutor
import yaml
from server import NDJSON, Server

VERSION = 'v9.6.0'
ROOT = pathlib.Path(__file__).parent.parent / 'target/elasticsearch-tests'
MAIN = 'rest-api-spec/src/yamlRestTest/resources/rest-api-spec/test'
module = lambda name: f'modules/{name}/src/yamlRestTest/resources/rest-api-spec/test'
ANALYSIS = module('analysis-common'); MODULES = [module(m) for m in ('aggregations', 'ingest-common', 'lang-mustache', 'lang-painless', 'reindex', 'runtime-fields-common')]
API = 'rest-api-spec/src/main/resources/rest-api-spec/api'
ANALYZERS = 'Analyzers, languages and synonyms'
# What an app that searches its own records uses. The other folders are about running a cluster (nodes, shards,
# snapshots, tasks) and about metrics and logs. The last line of the output says how many tests that leaves out.
AREAS = {
    'Searching': ['search', 'search.highlight', 'search.inner_hits', 'count', 'msearch', 'scroll', 'suggest', 'explain', 'range', 'mlt', 'field_caps', 'terms_enum', 'search_shards', 'rank_eval', 'open_point_in_time', 'indices.validate_query', 'search.suggest'],
    'Counting (aggregations)': ['aggregations', 'search.aggregation'],
    'Records': ['index', 'create', 'get', 'get_source', 'exists', 'delete', 'update', 'bulk', 'mget', 'termvectors', 'mtermvectors', 'delete_by_query', 'update_by_query', 'reindex'],
    'Indexes, fields and aliases': ['indices.create', 'indices.delete', 'indices.exists', 'indices.get', 'indices.get_mapping', 'indices.put_mapping', 'indices.get_field_mapping', 'indices.get_settings', 'indices.put_settings', 'indices.analyze', 'indices.refresh', 'indices.flush', 'indices.open', 'indices.close', 'indices.put_alias', 'indices.get_alias', 'indices.delete_alias', 'indices.exists_alias', 'indices.update_aliases', 'indices.put_index_template', 'indices.get_index_template', 'indices.delete_index_template', 'indices.exists_index_template', 'indices.put_template', 'indices.get_template', 'indices.exists_template', 'indices.sort', 'mapping', 'cat.indices', 'cat.count', 'cat.aliases', 'cat.templates', 'info', 'ping'],
    ANALYZERS: ['synonyms'],
    'Scripts and search templates': ['scripts', 'painless', 'runtime_fields', 'search.templates', 'lang_mustache'],
    'Processors': ['ingest'],
    'Vectors': ['search.vectors', 'search.retrievers'],
}
DONE, REFUSED, WRONG, SKIPPED = 'the same', 'refused', 'differs', 'skipped'

class Refused(Exception): pass
def refuse(error):
    """Speir names itself in every error about something it doesn't have."""
    if isinstance(error, dict) and 'Speir' in str(error.get('reason')): raise Refused(error['reason'])

class Skip(Exception): pass
class Wrong(Exception): pass


def download():
    if all((ROOT / m).exists() for m in (ANALYSIS, *MODULES)): return
    print(f"Downloading Elasticsearch {VERSION}'s REST tests", file=sys.stderr); part = ROOT.with_suffix('.part'); subprocess.run(['rm', '-rf', part, ROOT], check=True); part.parent.mkdir(exist_ok=True)
    git = lambda *args: subprocess.run(['git', '-c', 'advice.detachedHead=false', *args], check=True)
    git('clone', '-q', '--depth', '1', '--branch', VERSION, '--filter=blob:none', '--sparse', 'https://github.com/elastic/elasticsearch.git', str(part))
    git('-C', str(part), 'sparse-checkout', 'set', '--no-cone', *(f'/{p}/*' for p in (MAIN, *MODULES, ANALYSIS, API))); part.rename(ROOT)

def find(answer, path, kept):
    """`hits.hits.0._id` in an answer. A dot in a name is written `\\.`."""
    if path in ('', '$body'): return answer
    at = answer
    for part in re.split(r'(?<!\\)\.', path.removeprefix('$body.').lstrip('.')):
        part = re.sub(r'\\+\.', '.', part); part = str(kept.get(part[1:], part)) if part.startswith('$') else part
        if isinstance(at, list) and part.lstrip('-').isdigit() and int(part) < len(at): at = at[int(part)]
        elif isinstance(at, dict) and part == '_arbitrary_key_' and at: at = next(iter(at))
        elif isinstance(at, dict) and part in at: at = at[part]
        else: return None
    return at

def one_line(text):
    """JSON that's written over several lines, on one, as Elasticsearch's own runner sends it."""
    if '\n' not in text.strip(): return text
    try: return json.dumps(json.loads(text))
    except ValueError: return text

def fill(v, kept):
    """Replace `$name` with what an earlier step kept under that name."""
    if isinstance(v, str):
        if v.startswith('$') and v[1:] in kept: return kept[v[1:]]
        return re.sub(r'\$\{(\w+)\}', lambda m: str(kept.get(m[1], m[0])), v)
    if isinstance(v, dict): return {fill(k, kept): fill(x, kept) for k, x in v.items()}
    return [fill(x, kept) for x in v] if isinstance(v, list) else v

def same(want, got):
    if isinstance(want, str) and len(want) > 1 and want.strip().startswith('/') and want.strip().endswith('/'): return isinstance(got, (str, int, float)) and re.search(want.strip()[1:-1], str(got), re.X) is not None
    if isinstance(want, str) and isinstance(got, float) and re.fullmatch(r'-?\d+(\.\d+)?E\d+', want): return float(want) == got # Not a number in YAML.
    if isinstance(want, bool) or isinstance(got, bool): return want is got or str(want).lower() == str(got).lower()
    if isinstance(want, (int, float)) and isinstance(got, (int, float)): return abs(want - got) <= 1e-6 * max(1, abs(want))
    if isinstance(want, dict): want = {str(k): v for k, v in want.items()}; return isinstance(got, dict) and want.keys() == got.keys() and all(same(w, got[k]) for k, w in want.items())
    if isinstance(want, list): return isinstance(got, list) and len(want) == len(got) and all(map(same, want, got))
    return want == got or (want is not None and got is not None and str(want) == str(got) and not isinstance(got, (dict, list)))


class Player:
    def __init__(self, server):
        self.server, self.apis = server, {}
        for f in (ROOT / API).glob('*.json'): self.apis |= json.loads(f.read_text())

    def ask(self, name, args):
        if name == 'raw': return self.server.client(args['method'], '/' + args['path'].lstrip('/'), args.get('body'))
        if name not in self.apis: raise Skip(f'an API without a description: {name}')
        args = dict(args or {}); body = args.pop('body', None); ignore = args.pop('ignore', None)
        if name.startswith('cat.'): args.pop('method', None)
        paths = [p for p in self.apis[name]['url']['paths'] if all(args.get(part) not in (None, '') for part in p.get('parts', {}))]
        if not paths: raise Skip('a request without what its address needs')
        path = max(paths, key=lambda p: len(p.get('parts', {}))); text = lambda v: ','.join(map(text, v)) if isinstance(v, list) else str(v).lower() if isinstance(v, bool) else str(v)
        url = re.sub(r'\{(\w+)\}', lambda m: urllib.parse.quote(text(args[m[1]]), safe=',*'), path['path']); rest = {k: text(v) for k, v in args.items() if k not in path.get('parts', {})}
        method = next(m for m in (['POST', 'PUT', 'GET', 'DELETE'] if body is not None else ['GET', 'HEAD', 'PUT', 'POST', 'DELETE']) if m in path['methods']) if name != 'index' else 'PUT' if 'id' in args else 'POST'
        kind = 'application/json'
        if isinstance(body, list) or name in ('bulk', 'msearch'):
            rows = body.strip().split('\n') if isinstance(body, str) else body; body = ''.join((one_line(r) if isinstance(r, str) else json.dumps(r, default=str)).strip() + '\n' for r in rows); kind = NDJSON
        elif isinstance(body, dict): body = json.dumps(body, default=str)
        status, answer = self.server.client(method, url + ('?' + urllib.parse.urlencode(rest) if rest else ''), body, kind)
        return (200 if ignore and status in (ignore if isinstance(ignore, list) else [ignore]) else status), (status == 200 if method == 'HEAD' else answer)

    def play(self, steps):
        answer, kept = None, {}
        for step in steps:
            (what, v), = step.items()
            if what in ('skip', 'requires'): self.wants(what, v); continue
            if what == 'do': answer = self.do(dict(v), kept); continue
            if what == 'set': kept |= {name: find(answer, path, kept) for path, name in v.items()}; continue
            if what in ('is_true', 'is_false'):
                got = find(answer, v, kept); empty = got in (None, False, '', 0, 'false') and got != []
                if empty == (what == 'is_true'): raise Wrong(f'{what} {v}: {got!r}'[:200])
                continue
            if what == 'exists':
                if find(answer, v, kept) is None: raise Wrong(f'exists {v}')
                continue
            if what not in CHECKS: raise Skip(f'a check called {what}')
            for path, want in v.items():
                got, want = find(answer, str(path), kept), fill(want, kept)
                try: good = CHECKS[what](want, got)
                except TypeError: good = False
                if not good: raise Wrong(f'{path or "the answer"} is {json.dumps(got, default=str)[:150]}, not {what} {json.dumps(want, default=str)[:150]}')

    def wants(self, what, v):
        if not isinstance(v, dict): return
        if what == 'skip' and ({'cluster_features', 'capabilities', 'known_issues'} & v.keys() or str(v.get('version', '')).strip() == 'all' or 'awaits_fix' in v): raise Skip('not for this version')
        features = v.get('test_runner_features', v.get('features', [])); features = [features] if isinstance(features, str) else features
        if missing := set(features) - {'headers', 'allowed_warnings', 'allowed_warnings_regex', 'warnings', 'warnings_regex', 'contains', 'close_to', 'capabilities', 'arbitrary_key', 'default_shards', 'is_after', 'gtelte', 'stash_in_key', 'stash_in_path', 'no_xpack'}: raise Skip(f'needs {missing}')

    def do(self, v, kept):
        catch = v.pop('catch', None); headers = v.pop('headers', None)
        for k in ('warnings', 'warnings_regex', 'allowed_warnings', 'allowed_warnings_regex', 'node_selector'): v.pop(k, None)
        (name, args), = v.items(); args = fill(args or {}, kept)
        if headers and any(k.lower() in ('content-type', 'accept') and 'json' not in str(x) for k, x in headers.items()): raise Skip('not JSON')
        status, answer = self.ask(name, args); error = answer.get('error') if isinstance(answer, dict) else None
        refuse(error)
        if name.startswith(('exists', 'indices.exists')) and status not in (200, 404): raise Refused(f'Speir has another answer for {name}, status {status}') # Without a body to say why.
        if name in ('bulk', 'msearch', 'mget') and status == 200:
            for item in answer.get('items', answer.get('responses', answer.get('docs', []))):
                refuse(item.get('error')); [refuse(x.get('error')) for x in item.values() if isinstance(x, dict)]
        if catch is None:
            if status >= 400 and answer is not False: raise Wrong(f'{name}: status {status}: {json.dumps(error)[:250]}')
        elif catch == 'param':
            if status < 400: raise Wrong(f'{name}: no error')
        else:
            codes = {'bad_request': [400], 'missing': [404], 'conflict': [409], 'unauthorized': [401], 'forbidden': [403], 'request': range(400, 600), 'request_timeout': [408], 'unavailable': [503]}
            if status not in codes.get(catch, range(400, 600)): raise Wrong(f'{name}: status {status} instead of an error ({catch})')
            if catch.startswith('/') and not re.search(catch.strip('/').strip(), json.dumps(answer, ensure_ascii=False).replace('\\"', '"')): raise Wrong(f'another error than {catch}: {json.dumps(error)[:250]}')
        return answer

    def clean(self):
        if any(self.server.client('GET', '/_cluster/settings')[1].values()): self.server.client('PUT', '/_cluster/settings', json.dumps({k: {'*': None} for k in ('persistent', 'transient')}))
        for row in self.server.client('GET', '/_cat/indices?format=json&expand_wildcards=all')[1]: self.server.client('DELETE', '/' + urllib.parse.quote(row['index']))
        for kind in ('index', 'component'): [self.server.client('DELETE', f"/_{kind}_template/{urllib.parse.quote(row['name'], '')}") for row in self.server.client('GET', f'/_{kind}_template')[1][f'{kind}_templates']]
        for name in self.server.client('GET', '/_template')[1]: self.server.client('DELETE', f"/_template/{urllib.parse.quote(name, '')}")
        for row in self.server.client('GET', '/_synonyms?size=1000')[1]['results']: self.server.client('DELETE', '/_synonyms/' + urllib.parse.quote(row['synonyms_set'], ''))

CHECKS = {
    'match': same, 'length': lambda want, got: got is not None and len(got) == int(want), 'gt': lambda want, got: got > want, 'gte': lambda want, got: got >= want, 'lt': lambda want, got: got < want, 'lte': lambda want, got: got <= want,
    'close_to': lambda want, got: abs(got - want['value']) <= want['error'], 'contains': lambda want, got: any(same(want, g) or (isinstance(want, dict) and isinstance(g, dict) and all(k in g and same(w, g[k]) for k, w in want.items())) for g in got) if isinstance(got, list) else want in got,
}

class Loader(yaml.SafeLoader): pass
# A date stays the text it is.
Loader.yaml_implicit_resolvers = {k: [r for r in v if r[0] != 'tag:yaml.org,2002:timestamp'] for k, v in yaml.SafeLoader.yaml_implicit_resolvers.items()}
# And 1.5E8 is a number, which PyYAML only sees with a sign in it.
Loader.add_implicit_resolver('tag:yaml.org,2002:float', re.compile(r'^[-+]?[0-9]+(\.[0-9]*)?[eE][-+]?[0-9]+$'), list('-+0123456789'))

def documents(file): return yaml.load_all(file.read_text(), Loader)

def tests(only):
    folders = {f: area for area, fs in AREAS.items() for f in fs}
    for base in (ROOT / m for m in (MAIN, *MODULES)):
        for file in sorted(base.rglob('*.yml')):
            name = str(file.relative_to(base).with_suffix('')); area = folders.get(name.split('/')[0])
            if area and (not only or any(o in name for o in only)): yield area, name, file
    for file in sorted((ROOT / ANALYSIS).rglob('*.yml')):
        name = 'analysis/' + str(file.relative_to(ROOT / ANALYSIS).with_suffix(''))
        if 'cluster.stats' not in name and (not only or any(o in name for o in only)): yield ANALYZERS, name, file


if __name__ == '__main__':
    a = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    a.add_argument('only', nargs='*'); a.add_argument('--why', action='store_true'); a.add_argument('--differs', action='store_true'); a.add_argument('--json'); a.add_argument('--jobs', type=int, default=6); a = a.parse_args()
    download(); local, servers, lock = threading.local(), [], threading.Lock()
    def play(item):
        """The results of one file, on the Speir that this thread has for itself."""
        if not hasattr(local, 'player'):
            with lock: servers.append(server := Server())
            local.player = Player(server.start())
        (area, name, file), player, parts, results = item, local.player, {}, []
        for doc in documents(file): parts |= doc or {}
        setup, teardown = parts.pop('setup', None) or [], parts.pop('teardown', None) or []
        for title, steps in parts.items():
            try: player.play([*setup, *(steps or [])]); how, why = DONE, ''
            except Refused as e: how, why = REFUSED, str(e)
            except Skip as e: how, why = SKIPPED, str(e)
            except Wrong as e: how, why = WRONG, str(e)
            results.append({'area': area, 'test': f'{name}: {title}', 'result': how, 'why': why}); player.clean()
        return results
    with ThreadPoolExecutor(a.jobs) as pool: results = [r for rows in pool.map(play, tests(a.only)) for r in rows]
    for server in servers: server.clean()
    if a.json: pathlib.Path(a.json).write_text(json.dumps(results, indent=1))
    if a.why: [print(f'{n:5} {why}') for why, n in collections.Counter(r['why'] for r in results if r['result'] == REFUSED).most_common()]
    if a.differs: [print(f"{r['test']}\n      {r['why']}") for r in results if r['result'] == WRONG]
    print(f"{'':34}{'tests':>7}{'the same':>10}{'refused':>9}{'differs':>9}")
    for area in [*AREAS, None]:
        n = collections.Counter(r['result'] for r in results if area in (None, r['area'])); total = sum(n.values()) - n[SKIPPED]
        if total: print(f"{area or 'All':34}{total:7}{n[DONE]:10}{n[REFUSED]:9}{n[WRONG]:9}   {n[DONE] / total:4.0%}")
    if not a.only:
        names = {area for areas in AREAS.values() for area in areas}
        others = [len((doc or {}).keys() - {'setup', 'teardown'}) for file in (ROOT / MAIN).rglob('*.yml') if file.relative_to(ROOT / MAIN).parts[0] not in names for doc in documents(file)]
        print(f"Skipped {sum(r['result'] == SKIPPED for r in results)} that need something this script can't do. Left out {sum(others)} about running a cluster, metrics and logs.")
