"""Write ../BENCHMARKS.md and its charts from results/growth.json: python3 report.py"""
import json, pathlib

ROOT = pathlib.Path(__file__).parent
data = json.loads((ROOT / 'results/growth.json').read_text()); SLOW = 100
# name in the results -> name on the page, what's in a record
SETS = {
    'products-small': ('Small products', 'a title, a line of text, brand, category, tags, price, rating, stock and date'),
    'products': ('Products', 'the same with a paragraph of text'),
    'products-large': ('Large products', 'the same with a page of text'),
    'articles': ('Articles', 'mostly text: a headline and a paragraph, a category, a date'),
    'orders': ('Orders', 'mostly fields: 10 keywords, 6 numbers, 3 dates, little text'),
}
SETS = {k: v for k, v in SETS.items() if k in data['sets']}
SEARCH = 'word + filters + sort'; REPORT = 'monthly report over everything'; ADDING = f'{SEARCH}, while adding'
# One hue from light to dark for sizes, three hues for kinds. Products are in both, in the same blue.
GROUPS = {'size': {'products-small': ('#84b9f3', '#1757ac'), 'products': ('#257de0', '#338ced'), 'products-large': ('#0f4a96', '#b6d5f8')},
          'kind': {'products': ('#257de0', '#338ced'), 'articles': ('#f47230', '#e76624'), 'orders': ('#00b894', '#00a888')}}
PANELS = {
    'search': ('Word + filters + sort', '19 of 20 searches finish within, in ms', lambda s: s['ms'][SEARCH][1], 'ms'),
    'report': ('Monthly report over every record', '19 of 20 finish within, in ms', lambda s: s['ms'][REPORT][1], 'ms'),
    'memory': ('Memory while searching', f"in MB, with a limit of {data['searching_limit'][:-1]} MB", lambda s: s['memory_mb']['docker'], 'MB'),
    'disk': ('Disk', 'in GB', lambda s: s['disk_mb'] / 1000, 'GB'),
}

def steps(name): return data['sets'][name]['steps']
def bytes_(name): return f"{round(sum(s['bytes'] for s in steps(name)) / len(steps(name)), -1):,.0f} B"
def millions(n): return f'{n / 1e6:.2f}'.rstrip('0').rstrip('.') + 'M'
def number(v): return f'{v:.1f}' if v < 9.95 else f'{v:,.0f}'

def time(step, request): return step['during_adding_ms'][1] if request == ADDING else step['ms'][request][1]

def slow_from(name, request):
    """The record count from which three steps in a row are too slow, or None if that never happens."""
    found, all_ = steps(name), [time(s, request) for s in steps(name)]
    return next((found[i]['records'] for i in range(len(all_) - 2) if min(all_[i:i + 3]) > SLOW), None)

def scale(top):
    """A round tick for an axis that reaches `top`, with four to six of them."""
    size = 10 ** (len(str(int(top))) - 1)
    return next(t for t in (size * f for f in (.1, .2, .25, .5, 1, 2, 2.5, 5)) if top / t <= 5)

def chart(group, panel):
    title, unit, value, short = PANELS[panel]; colors = {k: c for k, c in GROUPS[group].items() if k in SETS}
    # The same axis for both groups, so that their charts can be compared.
    top = max(value(s) for g in GROUPS.values() for k in g if k in SETS for s in steps(k)); tick = scale(top); top = -(-top // tick) * tick
    if panel == 'memory': top, tick = int(data['searching_limit'][:-1]), 64
    short_of = [k for k in colors if len(steps(k)) < max(map(lambda k: len(steps(k)), SETS))]; extra = 14 * len(short_of)
    W, H, L, R, T, B = 400, 262 + extra, 40, 50, 76, 44 + extra
    def x(n): return L + n / 5e6 * (W - L - R)
    def y(v): return H - B - v / top * (H - T - B)
    out = [f'<text class="title" x="12" y="22">{title}</text><text x="12" y="38">{unit}</text>']; at = 12
    for k in colors: out.append(f'<rect class="{k}" x="{at}" y="51" width="14" height="3" rx="1.5"/><text class="name" x="{at + 19}" y="57">{SETS[k][0]}</text>'); at += 34 + 6.3 * len(SETS[k][0])
    for i in range(round(top / tick) + 1): v = i * tick; out.append(f'<line class="{"grid" if i else "axis"}" x1="{L}" x2="{W - R}" y1="{y(v):.1f}" y2="{y(v):.1f}"/><text text-anchor="end" x="{L - 6}" y="{y(v) + 4:.1f}">{v:,g}</text>')
    for n in range(6): out.append(f'<text text-anchor="middle" x="{x(n * 1e6):.1f}" y="{H - B + 15}">{n}{"M" if n else ""}</text>')
    if short == 'ms' and top > SLOW: out.append(f'<line class="slow" x1="{L}" x2="{W - R}" y1="{y(SLOW):.1f}" y2="{y(SLOW):.1f}"/><text x="{L + 4}" y="{y(SLOW) - 5:.1f}">{SLOW} ms</text>')
    ends = []
    for k in colors:
        points = [(x(s['records']), y(value(s))) for s in steps(k)]; last = points[-1]
        out.append(f'<path class="{k}" d="M' + 'L'.join(f'{a:.1f} {b:.1f}' for a, b in points) + f'"/><circle class="{k}" cx="{last[0]:.1f}" cy="{last[1]:.1f}" r="4"/>'); ends.append((last, value(steps(k)[-1])))
    labels = []  # a number at the end of each line, unless it would touch another one
    for (a, b), v in sorted(ends, key=lambda e: -e[1]):
        if all(abs(b - other) >= 12 for other in labels): labels.append(b); early = a < W - R - 1; out.append(f'<text class="name" x="{a + (6 if early else 8):.1f}" y="{b + (17 if early else 4):.1f}">{number(v)} {short}</text>')
    out.append(f'<text x="12" y="{H - 8 - extra}">Generated records, one request at a time, M2 MacBook Air</text>')
    for i, k in enumerate(short_of): out.append(f'<text x="12" y="{H - 8 - extra + 14 * (i + 1)}">{SETS[k][0]} stopped at {millions(steps(k)[-1]["records"])}: the disk was nearly full</text>')
    def css(i): return ''.join(f'path.{k}{{stroke:{c[i]}}}circle.{k},rect.{k}{{fill:{c[i]}}}' for k, c in colors.items())
    style = ('text{font:11px system-ui,-apple-system,"Segoe UI",sans-serif;fill:#666}.name{fill:#191919}.title{font-size:14px;font-weight:600;fill:#191919}path{fill:none;stroke-width:2;stroke-linejoin:round;stroke-linecap:round}'
             'circle{stroke:#fff;stroke-width:2}.back{fill:#fff}.grid{stroke:#e7e7e7}.axis{stroke:#c2c2c2}.slow{stroke:#191919}' + css(0) +
             '@media(prefers-color-scheme:dark){text{fill:#9c9c9c}.name,.title{fill:#efefef}circle{stroke:#191919}.back{fill:#191919}.grid{stroke:#303030}.axis{stroke:#474747}.slow{stroke:#efefef}' + css(1) + '}')
    says = f'{title}, {unit}: ' + ', '.join(f"{SETS[k][0].lower()} {number(value(steps(k)[-1]))} {short} at {millions(steps(k)[-1]['records'])}" for k in colors)
    path = ROOT / f'results/growth-{group}-{panel}.svg'
    path.write_text(f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {W} {H}" width="{W}" height="{H}" role="img" aria-label="{says}"><style>{style}</style><rect class="back" width="{W}" height="{H}" rx="8"/>{"".join(out)}</svg>\n')
    return f'<img src="bench/results/{path.name}" width="400" alt="{says}">'

LEFT = ('', 'ms', 'Is')
def table(head, rows): return '\n'.join('| ' + ' | '.join(map(str, r)) + ' |' for r in [head, ['---' if h in LEFT else '---:' for h in head], *rows])
def last(k): return steps(k)[-1]
def cell(k, request):
    slow = slow_from(k, request); return number(time(last(k), request)) + (f' (slow from {millions(slow)})' if slow else '')

REQUESTS = [*last(next(iter(SETS)))['ms'], ADDING]
TOP = max(last(k)['records'] for k in SETS); FULL = [k for k in SETS if last(k)['records'] == TOP]
def title(k): return SETS[k][0] + ('' if k in FULL else f", {millions(last(k)['records'])} records")
glance = table(['', 'A record', 'Is', 'Disk', 'Memory', 'Peak while adding', 'Records added a second'],
    [[f'**{title(k)}**', bytes_(k), SETS[k][1], f"{last(k)['disk_mb'] / 1000:.1f} GB", f"{last(k)['memory_mb']['docker']} MB", f"{max(s['peak_adding_mb']['docker'] for s in steps(k))} MB", f"{round(sum(s['records'] for s in steps(k)[:1]) * len(steps(k)) / sum(s['add_s'] for s in steps(k)), -2):,.0f}"] for k in SETS])
speed = table(['ms'] + [title(k) for k in SETS], [[r] + [cell(k, r) for k in SETS] for r in REQUESTS])

def every(k):
    events = ''.join(f"\nAt {e['records']:,} records it {e['event']}. Started again, it had all its records.\n" for e in data['sets'][k]['events']) + (f"\nIt stopped there because {data['sets'][k]['stopped']}.\n" if data['sets'][k].get('stopped') else '')
    rows = [[f"{s['records']:,}"] + [number(time(s, r)) for r in REQUESTS] + [f"{s['add_s']:.0f} s", s['memory_mb']['docker'], s['peak_adding_mb']['docker'], f"{s['disk_mb']:,}"] for s in steps(k)]
    return f"<details><summary><b>{SETS[k][0]}</b>, {bytes_(k)} a record</summary>\n\n" + table(['Records', *REQUESTS, 'adding 250,000', 'memory, MB', 'peak while adding, MB', 'disk, MB'], rows) + f'\n{events}\n</details>\n'

def between(values): low, high = min(values), max(values); return f'{number(low)} to {number(high)}'
everything = [s for k in SETS for s in steps(k)]; ends = [last(k) for k in FULL]
HEAVY = [r for r in REQUESTS if 'everything' in r]; ORDINARY = [r for r in REQUESTS if r not in HEAVY and r != ADDING]
findings = '\n'.join([
    f"- **{'Every kind of record' if FULL == list(SETS) else f'{len(FULL)} of the {len(SETS)} kinds of records'} reached {TOP / 1e6:.0f} million with {data['searching_limit'][:-1]} MB{'' if FULL == list(SETS) else ', and the other one stopped for lack of disk, not memory'}.** Memory hardly grew on the way: {between([s['memory_mb']['docker'] for s in everything])} MB, whatever the size.",
    f"- **Ordinary requests stay under {-(-max(time(s, r) for s in everything for r in ORDINARY) // 10) * 10:.0f} ms.** The slowest are words with typos. At 5 million, a word with filters and sorting takes {between([time(s, SEARCH) for s in ends])} ms.",
    f"- **More text makes searching for words slower, but not filters or reports.** Reports only depend on how many records they go over: about {sum(time(s, REPORT) for s in ends) / sum(s['records'] for s in ends) * 1e6:.0f} ms for each million. Tie them to a search or a filter when there are more than a million.",
    f"- **Disk is about the size of the records as JSON**: {between([s['disk_mb'] / 1000 for s in ends])} GB for {TOP / 1e6:.0f} million.",
    f"- **Searches are slower during a bulk load**: up to {max(time(s, ADDING) for s in everything):.0f} ms. Adding also uses more memory, up to {max(s['peak_adding_mb']['docker'] for s in everything)} MB."])

charts = {g: '\n'.join(chart(g, p) for p in PANELS) for g in GROUPS}
page = (ROOT / 'report-template.md').read_text()
for name, text in {'findings': findings, 'glance': glance, 'stopped': ' '.join(f"**{SETS[k][0]} stopped at {last(k)['records'] / 1e6:g} million, because {data['sets'][k].get('stopped', 'the test was cut short')}.** {data['sets'][k].get('note', '')}" for k in SETS if k not in FULL), 'speed': speed, 'size': charts['size'], 'kind': charts['kind'], 'every': '\n'.join(map(every, SETS)).rstrip(), 'machine': data['machine']}.items():
    assert '{{%s}}' % name in page, name; page = page.replace('{{%s}}' % name, text)
(ROOT.parent / 'BENCHMARKS.md').write_text(page)
print('BENCHMARKS.md:', ', '.join(f'{k} up to {last(k)["records"]:,}' for k in SETS))
