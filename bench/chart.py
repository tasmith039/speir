"""Draw results/stress.json as a chart: python3 chart.py  ->  results/stress.html (open it in a browser)."""
import json, pathlib

ROOT = pathlib.Path(__file__).parent
data = json.loads((ROOT / 'results/stress.json').read_text()); steps, SLOW = data['steps'], data['slow_ms']
SERIES = [('counts over all records', 'Counting over every record', '2'), ('word + filters + sort', 'Word + filters + sorting', '1'), ('one word', 'One word', '3')]


def limit(values):
    """The record count from which three steps in a row are too slow, or None if that never happens."""
    for i in range(len(values) - 2):
        if min(values[i:i + 3]) > SLOW: return steps[i]['records']

def panel(cap, top, tick, title):
    lines = [{'name': name, 'slot': slot, 'values': [s['ms'][cap][q][1] for s in steps], 'limit': limit([s['ms'][cap][q][1] for s in steps])} for q, name, slot in SERIES]
    return {'title': title, 'top': top, 'tick': tick, 'lines': lines}

def ceiling(cap, tick): return -(-max(s['ms'][cap][q][1] for s in steps for q, *_ in SERIES) // tick) * tick

def estimate(cap, query, start=10_000_000):
    """Where a straight line through the later steps gets too slow: (ms per million records, millions of records)."""
    points = [(s['records'] / 1e6, s['ms'][cap][query][1]) for s in steps if s['records'] >= start]
    x, y = (sum(p[i] for p in points) / len(points) for i in (0, 1))
    slope = sum((a - x) * (b - y) for a, b in points) / sum((a - x) ** 2 for a, _ in points)
    return slope, x + (SLOW - y) / slope

page = {'x': [s['records'] for s in steps], 'slow': SLOW, 'panels': [
    panel('1g', ceiling('1g', 100), 100, 'With 1 GB of memory'), panel('256m', ceiling('256m', 1000), 1000, 'With 256 MB of memory')]}

HTML = r'''<title>microsearch: search time as records are added</title>
<meta name="viewport" content="width=device-width, initial-scale=1">
<style>
:root { color-scheme: light; --page:#f9f9f9; --surface:#fff; --ink:#191919; --soft:#666; --grid:#e7e7e7; --axis:#c2c2c2; --s1:#257de0; --s2:#f47230; --s3:#00b894 }
@media (prefers-color-scheme: dark) { :root:not([data-theme=light]) { color-scheme: dark; --page:#0b0b0b; --surface:#191919; --ink:#efefef; --soft:#9c9c9c; --grid:#303030; --axis:#474747; --s1:#338ced; --s2:#e76624; --s3:#00a888 } }
:root[data-theme=dark] { color-scheme: dark; --page:#0b0b0b; --surface:#191919; --ink:#efefef; --soft:#9c9c9c; --grid:#303030; --axis:#474747; --s1:#338ced; --s2:#e76624; --s3:#00a888 }
* { box-sizing: border-box } body { margin: 0; background: var(--page); color: var(--ink); font: 14px/1.45 system-ui, sans-serif }
main { max-width: 860px; margin: 0 auto; padding: 16px 12px 32px }
h1 { font-size: 17px; margin: 0 0 2px } h2 { font-size: 14px; margin: 0 0 2px } p { margin: 0 0 8px; color: var(--soft); font-size: 13px }
section { background: var(--surface); border-radius: 8px; padding: 12px; margin: 12px 0; position: relative }
svg { display: block; width: 100%; touch-action: pan-y; outline-offset: 2px } svg text { font: 11px system-ui, sans-serif; fill: var(--soft) } svg text.name { fill: var(--ink); font-size: 12px; paint-order: stroke; stroke: var(--surface); stroke-width: 4px; stroke-linejoin: round }
.legend { display: flex; flex-wrap: wrap; gap: 2px 14px; font-size: 12px; margin: 4px 0 } .key { display: inline-block; width: 14px; height: 2px; border-radius: 1px; vertical-align: middle; margin-right: 6px }
.tip { position: absolute; pointer-events: none; background: var(--surface); border: 1px solid var(--axis); border-radius: 6px; z-index: 1; padding: 6px 8px; font-size: 12px; white-space: nowrap; box-shadow: 0 2px 8px #0002 } .tip b { font-variant-numeric: tabular-nums } .tip span { color: var(--soft) }
.scroll { overflow: auto; max-height: 420px } table { border-collapse: collapse; font-size: 12px; font-variant-numeric: tabular-nums; width: 100% } th, td { text-align: right; padding: 3px 8px; border-bottom: 1px solid var(--grid) } td { white-space: nowrap } th { min-width: 84px; position: sticky; top: 0; background: var(--surface); color: var(--soft); font-weight: 500 }
summary { cursor: pointer }
</style>
<main>
<h1>Search time as records are added</h1>
<p>Time that 19 of 20 searches finish within. Over 100 ms, the heavy line, counts as too slow; the labels show where that starts.</p>
<div id="panels"></div>
__ESTIMATE__
<p>One search at a time, on generated product records, in Docker on an M2 MacBook Air with other programs running. Nothing was being added while these were timed; searches during a big import are slower (see the table).</p>
<section><details><summary>All the numbers</summary><div class="scroll"><table id="table"></table></div></details></section>
</main>
<script>
const D = __DATA__, NS = 'http://www.w3.org/2000/svg'
const millions = n => (n / 1e6).toFixed(n % 1e6 ? (n % 1e5 ? 2 : 1) : 0) + 'M', ms = v => (v >= 1000 ? Math.round(v).toLocaleString('en-US') : v >= 10 ? v.toFixed(0) : v.toFixed(1)) + ' ms'
const add = (parent, tag, attrs = {}, text) => { const e = parent.appendChild(tag === 'svg' || parent.namespaceURI === NS ? document.createElementNS(NS, tag) : document.createElement(tag)); for (const k in attrs) e.setAttribute(k, attrs[k]); if (text != null) e.textContent = text; return e }

function draw(box, p) {
  box.replaceChildren(); add(box, 'h2', {}, p.title)
  const legend = add(box, 'div', { class: 'legend' })
  for (const l of p.lines) { const item = add(legend, 'span'); add(item, 'i', { class: 'key', style: `background:var(--s${l.slot})` }); item.append(l.name) }
  const W = box.clientWidth - 24, H = Math.max(190, Math.min(300, W * .5)), L = 38, R = 14, T = 24, B = 34, last = D.x.at(-1), end = Math.ceil(last / 1e6) * 1e6
  const X = n => L + n / end * (W - L - R), Y = v => H - B - v / p.top * (H - T - B)
  const svg = add(box, 'svg', { viewBox: `0 0 ${W} ${H}`, height: H, tabindex: 0, role: 'img', 'aria-label': `${p.title}: ` + p.lines.map(l => `${l.name} ${ms(l.values.at(-1))} at ${millions(last)} records`).join(', ') })
  for (let v = 0; v <= p.top; v += p.tick) { add(svg, 'line', { x1: L, x2: W - R, y1: Y(v), y2: Y(v), stroke: v ? 'var(--grid)' : 'var(--axis)' }); add(svg, 'text', { x: L - 6, y: Y(v) + 4, 'text-anchor': 'end' }, v.toLocaleString('en-US')) }
  add(svg, 'text', { x: L - 6, y: 10, 'text-anchor': 'end' }, 'ms')
  for (let n = 0; n <= end; n += 5e6) add(svg, 'text', { x: X(n), y: H - B + 15, 'text-anchor': 'middle' }, n ? millions(n) : '0')
  add(svg, 'text', { x: (L + W - R) / 2, y: H - 3, 'text-anchor': 'middle' }, 'records')
  add(svg, 'line', { x1: L, x2: W - R, y1: Y(D.slow), y2: Y(D.slow), stroke: 'var(--ink)', 'stroke-width': 1.5 })
  for (const l of p.lines) {
    add(svg, 'path', { d: l.values.map((v, i) => `${i ? 'L' : 'M'}${X(D.x[i]).toFixed(1)} ${Y(v).toFixed(1)}`).join(''), fill: 'none', stroke: `var(--s${l.slot})`, 'stroke-width': 2, 'stroke-linejoin': 'round', 'stroke-linecap': 'round' })
    add(svg, 'circle', { cx: X(last), cy: Y(l.values.at(-1)), r: 4, fill: `var(--s${l.slot})`, stroke: 'var(--surface)', 'stroke-width': 2 })
    if (l.limit) { const x = X(l.limit), y = Y(D.slow); add(svg, 'circle', { cx: x, cy: y, r: 5, fill: `var(--s${l.slot})`, stroke: 'var(--surface)', 'stroke-width': 2 }); const top = Math.min(y, ...l.values.filter((v, i) => X(D.x[i]) > x - 12 - 7 * millions(l.limit).length && D.x[i] <= l.limit).map(Y)); add(svg, 'text', { x: x - 7, y: top - 7, 'text-anchor': 'end', class: 'name' }, millions(l.limit)) }
  }
  const cross = add(svg, 'line', { y1: T, y2: H - B, stroke: 'var(--axis)', visibility: 'hidden' }), dots = p.lines.map(l => add(svg, 'circle', { r: 4, fill: `var(--s${l.slot})`, stroke: 'var(--surface)', 'stroke-width': 2, visibility: 'hidden' }))
  const tip = add(box, 'div', { class: 'tip', hidden: '' }); let at = D.x.length - 1
  const show = i => {
    at = Math.max(0, Math.min(D.x.length - 1, i)); const x = X(D.x[at]); cross.setAttribute('x1', x); cross.setAttribute('x2', x); cross.setAttribute('visibility', 'visible')
    dots.forEach((d, k) => { d.setAttribute('cx', x); d.setAttribute('cy', Y(p.lines[k].values[at])); d.setAttribute('visibility', 'visible') })
    tip.replaceChildren(); add(tip, 'div', {}, millions(D.x[at]) + ' records')
    for (const l of p.lines) { const row = add(tip, 'div'); add(row, 'i', { class: 'key', style: `background:var(--s${l.slot})` }); add(row, 'b', {}, ms(l.values[at])); row.append(' '); add(row, 'span', {}, l.name) }
    tip.hidden = false; const w = tip.offsetWidth; tip.style.top = svg.getBoundingClientRect().top - box.getBoundingClientRect().top + 4 + 'px'; tip.style.left = Math.max(4, x + 24 + w > box.clientWidth ? x - w : x + 24) + 'px'
  }
  const hide = () => { tip.hidden = true; for (const e of [cross, ...dots]) e.setAttribute('visibility', 'hidden') }
  svg.addEventListener('pointermove', e => { const r = svg.getBoundingClientRect(), n = ((e.clientX - r.left) - L) / (W - L - R) * end; show(D.x.reduce((best, v, i) => Math.abs(v - n) < Math.abs(D.x[best] - n) ? i : best, 0)) })
  svg.addEventListener('pointerleave', hide); svg.addEventListener('focus', () => svg.matches(':focus-visible') && show(at)); svg.addEventListener('blur', hide)
  svg.addEventListener('keydown', e => { const by = { ArrowLeft: -1, ArrowRight: 1 }[e.key]; if (by) { e.preventDefault(); show(at + by) } })
}
const boxes = D.panels.map(() => add(document.getElementById('panels'), 'section')), all = () => boxes.forEach((b, i) => draw(b, D.panels[i]))
all(); let width = innerWidth; addEventListener('resize', () => { if (innerWidth !== width) { width = innerWidth; all() } })
const table = document.getElementById('table'), head = add(add(table, 'thead'), 'tr'); for (const c of D.columns) add(head, 'th', {}, c)
const body = add(table, 'tbody'); for (const r of D.rows) { const tr = add(body, 'tr'); for (const c of r) add(tr, 'td', {}, c) }
</script>
'''

page['columns'] = ['Records'] + [f'{name}, {cap}' for cap in ('1 GB', '256 MB') for _, name, _ in SERIES] + ['Word + filters + sorting during an import', 'Add one record', 'Disk']
page['rows'] = [[f"{s['records']:,}"] + [f"{s['ms'][cap][q][1]:,.1f} ms" for cap in ('1g', '256m') for q, *_ in SERIES] + [f"{s['during_load_ms'][1]:,.0f} ms", f"{s['write_ms']:.0f} ms", f"{s['disk_mb']:,} MB"] for s in steps]
slope, where = estimate('1g', 'word + filters + sort'); guess = ''
if not page['panels'][0]['lines'][1]['limit']:
    guess = f"<p>Word + filters + sorting didn't get too slow with 1 GB. It grows by about {slope:.1f} ms per million records, so it would get there near {where:.0f}M. That is an estimate: the test ended at {steps[-1]['records'] / 1e6:.1f}M, when the disk was full.</p>"
(ROOT / 'results/stress.html').write_text('<!doctype html>\n<html lang="en">\n<meta charset="utf-8">\n' + HTML.replace('__ESTIMATE__', guess).replace('__DATA__', json.dumps(page, separators=(',', ':')).replace('<', '\\u003c')))
for p in page['panels']:
    for l in p['lines']: print(f"{p['title']:24} {l['name']:28} too slow from {l['limit'] and format(l['limit'], ',')}, {l['values'][-1]:.0f} ms at {steps[-1]['records']:,}")
print('during an import: too slow from', limit([s['during_load_ms'][1] for s in steps]))
