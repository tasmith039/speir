// How search works, in three short animations. Like viewer.js, it takes a place on the page to fill, and returns a function that clears up.

const make = (tag, properties = {}, ...inside) => { const e = Object.assign(document.createElement(tag), properties); e.append(...inside); return e; };
const set = (e, attributes) => { for (const k in attributes) e.setAttribute(k, attributes[k]); return e; };
const draw = (tag, attributes, parent, text = '') => { const e = set(document.createElementNS('http://www.w3.org/2000/svg', tag), attributes); e.textContent = text; parent.append(e); return e; };
/** From 0 to 1, starting at `from` and taking `long` seconds, slower at both ends. */
const ramp = (t, from, long) => { const u = Math.min(1, Math.max(0, (t - from) / long)); return u * u * (3 - 2 * u); };
const mix = (a, b, u) => a + (b - a) * u;
const at = (x, y) => `translate(${x.toFixed(1)} ${y.toFixed(1)})`;
const INK = 'var(--ink)', ASK = 'var(--ask)', TWO = 'var(--two)', BACK = 'var(--back)';

/**
 * `steps` are the name, the start in seconds and the explanation of each step. `play` makes the drawing, and returns
 * what puts it at a moment in time, which returns what to say next to the question.
 */
const ANIMATIONS = {
  words: {
    title: 'Finding by word', ask: [['wireless keyboard']], end: 27.5,
    label: 'Eight product titles split into an alphabetical list of twelve words, each with the numbers of the products it is in. The lists for wireless and keyboard share products 1, 2 and 3, which are the answer.',
    about: 'It looks at titles only. In Speir\'s own tests, a search like this over 5 million records typically took 1 ms.',
    steps: [
      ['Read', 0, 'The slow way: read every product and check it for both words. That\'s fine for 8, but not for 5 million.'],
      ['Index', 6, 'So each product is split into words when it\'s saved. Every word keeps a list of the products it\'s in, like the index of a book.'],
      ['Look up', 15, 'A search goes straight to its own words in the alphabetical list. It skips all the others, however many there are.'],
      ['Overlap', 19, 'Both lists are in order, so one pass finds the numbers they share. Only those products have both words.'],
    ],
    play(map) {
      const asked = ['wireless', 'keyboard'];
      const titles = ['Wireless Mechanical Keyboard', 'Wireless Keyboard and Mouse', 'Folding Wireless Keyboard', 'Split Keyboard', 'Piano Keyboard', 'Keyboard Wrist Rest', 'Wireless Keypad', 'Wireless Headphones'];
      const words = [...new Set(titles.join(' ').toLowerCase().split(' '))].sort();
      const recordY = (i) => 26 + i * 48, wordY = (r) => 20 + r * 32, columnX = (id) => 106 + (id - 1) * 33;
      const scan = draw('rect', { x: 8, width: 344, height: 38, rx: 10, fill: ASK, 'fill-opacity': 0.28 }, map);
      const chosen = asked.map(() => draw('rect', { x: 8, width: 344, height: 32, rx: 10, fill: 'var(--chosen)' }, map));
      const sweep = draw('rect', { y: 34, width: 30, height: 104, rx: 10, fill: ASK, 'fill-opacity': 0.35 }, map);
      const [records, numbers, texts, found] = Array.from({ length: 4 }, () => draw('g', {}, map));
      const numbered = (parent, y, n, fill) => { draw('circle', { cx: 28, cy: y, r: 11, fill }, parent); draw('text', { class: 'in', x: 28, y: y + 5 }, parent, n); };
      const seen = {}, tokens = [];
      const rows = titles.map((title, i) => {
        const row = draw('g', {}, records);
        numbered(row, recordY(i), i + 1, INK);
        let x = 50; // Each word is a text of its own, so they're put next to each other by measuring them.
        for (const word of title.split(' ')) {
          const key = word.toLowerCase(), nth = seen[key] = (seen[key] ?? -1) + 1;
          const text = draw('text', {}, texts, word), number = draw('g', {}, numbers), circle = draw('circle', { r: 11, fill: INK }, number);
          draw('text', { class: 'in', y: 5 }, number, i + 1);
          tokens.push({ word, key, nth, id: i + 1, row: words.indexOf(key), ask: asked.indexOf(key), x, text, number, circle });
          x += text.getComputedTextLength() + 4;
        }
        return row;
      });
      const both = titles.map((_, i) => i + 1).filter((id) => asked.every((a) => tokens.some((p) => p.id === id && p.key === a)));
      const results = both.map((id, n) => { const g = draw('g', {}, found), y = 216 + n * 48; numbered(g, y, id, ASK); draw('text', { x: 50, y: y + 5 }, g, titles[id - 1]); return g; });
      return (t, step) => {
        const up = ramp(t, 19.2, 1.2), pick = ramp(t, 15.8, 0.7), read = Math.min(8, Math.max(0, Math.floor((t - 0.8) / 0.55) + 1));
        const column = Math.min(8, Math.max(0, (t - 21) / 0.45 + 1));
        // While the list is being built, only the product being split stands out.
        const wait = (i) => 1 - 0.92 * ramp(t, 6, 0.5) * (1 - ramp(t, 6.4 + i * 0.75, 0.35));
        rows.forEach((row, i) => set(row, { opacity: wait(i) * (1 - ramp(t, 7.2 + i * 0.75, 0.5)) }));
        set(scan, { y: recordY(Math.max(1, read) - 1) - 19, opacity: read && t < 5.8 ? 1 : 0 });
        for (const p of tokens) {
          const go = ramp(t, 6.8 + (p.id - 1) * 0.75, 1.1), kept = p.ask >= 0, hit = both.includes(p.id) && kept && t >= 21 && column >= p.id;
          const y = kept ? mix(wordY(p.row), 56 + p.ask * 60, up) : wordY(p.row), dim = kept ? 1 : (1 - 0.75 * pick) * (1 - up);
          p.text.textContent = go > 0.5 ? p.key : p.word;
          set(p.text, { x: mix(mix(p.x, 24, go), 16, up), y: mix(recordY(p.id - 1), y, go) + 5, opacity: go === 1 && p.nth ? 0 : dim * wait(p.id - 1) });
          set(p.number, { transform: at(mix(mix(28, 130 + p.nth * 36, go), columnX(p.id), kept ? up : 0), mix(recordY(p.id - 1), y, go)), opacity: go ? (kept && t > 24.6 && !hit ? 0.3 : dim) : 0 });
          set(p.circle, { fill: hit ? ASK : INK });
        }
        asked.forEach((a, i) => set(chosen[i], { y: mix(wordY(words.indexOf(a)), 56 + i * 60, up) - 16, opacity: pick }));
        set(sweep, { x: columnX(Math.max(1, Math.floor(column))) - 15, opacity: t >= 21 && t < 24.6 ? 1 : 0 });
        results.forEach((g, n) => set(g, { opacity: ramp(t, 21.3 + (both[n] - 1) * 0.45, 0.4) }));
        return [read && `${read} of 8 read`, t > 14 && `${words.length} words`, t > 16 && `2 of ${words.length} words`, t > 24.6 && `${both.length} found`][step];
      };
    },
  },

  ranking: {
    title: 'What comes first', ask: [['wireless', ASK], [' '], ['keyboard', TWO]], end: 26,
    label: 'Eight product titles, each with a bar of points for the words wireless and keyboard. Sorted by points: Wireless Mechanical Keyboard and Folding Wireless Keyboard 2.43, Wireless Keyboard and Mouse 2.10, Wireless Keypad and Wireless Headphones 1.53, Split Keyboard and Piano Keyboard 1.35, Keyboard Wrist Rest 1.14.',
    about: 'Real scores from Speir for the products of examples/run.py, looking at titles only. The top two tie. A word that\'s repeated also adds points, and an app can make some fields count more than others.',
    steps: [
      ['Match', 0, '8 of the shop\'s 22 products have “wireless” or “keyboard” in the title. Which should come first?'],
      ['Points', 5.5, 'Every word found adds points, and a rarer word adds more. “wireless” is in 5 of the 22 titles, “keyboard” in 6.'],
      ['Length', 13, 'A word counts for more in a short title, where it\'s more of what the title says. So bars grow or shrink with length.'],
      ['Order', 19.5, 'Most points first. Here, both words beat one. After that, the rarer word and the shorter title win.'],
    ],
    play(map) {
      const colors = { wireless: ASK, keyboard: TWO }, left = 42, scale = 92;
      // What each word is worth in a title of average length: ln(1 + (22 - n + .5) / (n + .5)), for a word in n of the 22 titles.
      const worth = [1.4307, 1.2637];
      // The score Speir gives each title for "wireless" and for "keyboard".
      const rows = [
        ['Wireless Mechanical Keyboard', 1.2888, 1.1383], ['Wireless Keyboard and Mouse', 1.11501, 0.9848], ['Folding Wireless Keyboard', 1.2888, 1.1383], ['Split Keyboard', 0, 1.3486],
        ['Piano Keyboard', 0, 1.3486], ['Keyboard Wrist Rest', 0, 1.1383], ['Wireless Keypad', 1.5268, 0], ['Wireless Headphones', 1.5268, 0],
      ].map(([title, ...real], i) => ({ title, real, i, total: real[0] + real[1], words: {} }));
      [...rows].sort((a, b) => b.total - a.total || a.i - b.i).forEach((p, n) => { p.place = n; });
      // The best is drawn last, so it passes in front of the others when they move.
      for (const p of [...rows].sort((a, b) => b.place - a.place)) {
        p.row = draw('g', {}, map);
        draw('rect', { width: 360, height: 46, fill: BACK }, p.row);
        p.rank = draw('g', {}, p.row);
        draw('circle', { cx: 20, cy: 23, r: 11, fill: INK }, p.rank);
        draw('text', { class: 'in', x: 20, y: 28 }, p.rank, p.place + 1);
        const name = draw('text', { x: left, y: 16 }, p.row);
        p.title.split(' ').forEach((word, k) => { if (k) name.append(' '); p.words[word.toLowerCase()] = draw('tspan', {}, name, word); });
        p.long = draw('text', { class: 'quiet', x: 352, y: 16, 'text-anchor': 'end' }, p.row, `${p.title.split(' ').length} words`);
        p.bars = p.real.map((_, k) => draw('rect', { y: 23, height: 17, rx: 3, fill: Object.values(colors)[k] }, p.row));
        p.points = p.real.map(() => draw('text', { class: 'in', y: 36 }, p.row));
        p.sum = draw('text', { y: 36 }, p.row);
      }
      return (t, step) => {
        const fit = ramp(t, 15.8, 1.6), move = ramp(t, 20.6, 1.8);
        for (const p of rows) {
          set(p.row, { transform: at(0, 8 + 48 * mix(p.i, p.place, move)) });
          for (const word in colors) if (p.words[word]) set(p.words[word], { fill: t > 1.65 ? colors[word] : INK });
          let x = left, all = 0;
          p.real.forEach((score, k) => {
            const now = score && mix(worth[k], score, fit), wide = now * scale * ramp(t, 6.4 + k * 2.6 + p.i * 0.12, 0.8);
            set(p.bars[k], { x, width: Math.max(0, wide - 2).toFixed(1), opacity: wide > 2 ? 1 : 0 });
            set(p.points[k], { x: x + wide / 2, opacity: score ? ramp(t, 7.2 + k * 2.6 + p.i * 0.12, 0.3) : 0 }).textContent = now.toFixed(2);
            x += wide;
            all += now;
          });
          set(p.sum, { x: x + 5, opacity: ramp(t, 11.4, 0.4) }).textContent = all.toFixed(2);
          set(p.long, { opacity: ramp(t, 13.8, 0.5) * (1 - ramp(t, 19.6, 0.5)) });
          set(p.rank, { opacity: ramp(t, 22.5 + p.place * 0.15, 0.3) });
        }
        return [t > 1.6 && '8 of 22 match', '', '', t > 23.8 && 'best first'][step];
      };
    },
  },

  vectors: {
    title: 'Finding by meaning', ask: [['stargazing gift']], end: 23.5,
    label: 'Twelve products move from a list to a chart where similar ones sit close together. The question lands beside the telescopes, and a circle grows from it until it holds the three nearest: Telescope for Beginners, Star Atlas and Travel Telescope.',
    about: 'The points are placed by hand to show the idea, not by a real model. Speir has vector search, but no model of its own: your app makes the numbers. The search on this page goes by words.',
    steps: [
      ['Words', 0, 'Word search looks for “stargazing” and “gift”. No product has either word, so it finds nothing, though the shop sells telescopes.'],
      ['Map', 5.5, 'A model turns each product into numbers that stand for its meaning: two here, usually hundreds. Similar ones land close together.'],
      ['Question', 13.5, 'The question goes through the same model, so it becomes a point on the same chart.'],
      ['Nearest', 18, 'The answer is whatever is nearest to the question, closest first. It doesn\'t need to share a word with it.'],
    ],
    play(map) {
      const question = { x: 120, y: 130 }, star = 'M0-13Q1.5-1.5 13 0 1.5 1.5 0 13-1.5 1.5-13 0-1.5-1.5 0-13Z';
      const numbers = (p) => `${(p.x / 360).toFixed(2)}, ${(1 - p.y / 400).toFixed(2)}`;
      // Name, x and y on the chart, and where the label goes when it isn't to the right.
      const items = [
        ['Chef Knife', 262, 262], ['Travel Telescope', 95, 200, -50, 25], ['Split Keyboard', 55, 297], ['Water Bottle', 245, 365],
        ['Star Atlas', 182, 152], ['Toy Telescope', 235, 205], ['Bread Knife', 222, 292], ['Lunch Box', 150, 365],
        ['Telescope for Beginners', 165, 88], ['Piano Keyboard', 28, 262], ['Paring Knife', 250, 322], ['Wireless Keypad', 30, 332],
      ].map(([name, x, y, labelX = 12, labelY = 5], i) => ({ name, x, y, labelX, labelY, listX: [24, 206][i % 2], listY: 34 + (i >> 1) * 62, far: Math.hypot(x - question.x, y - question.y) }));
      const near = [...items].sort((a, b) => a.far - b.far).slice(0, 3);
      const grid = draw('path', { fill: 'none', stroke: INK, 'stroke-opacity': 0.12, d: 'M0 60H360M0 130H360M0 200H360M0 270H360M0 340H360M60 10V400M120 10V400M180 10V400M240 10V400M300 10V400' }, map);
      const disc = draw('circle', { cx: question.x, cy: question.y, fill: ASK, 'fill-opacity': 0.2 }, map);
      const lines = draw('g', { stroke: ASK, 'stroke-width': 2 }, map);
      for (const p of items) {
        p.rank = near.indexOf(p) + 1;
        if (p.rank) p.line = draw('line', { x1: question.x, y1: question.y, x2: p.x, y2: p.y }, lines);
        p.point = draw('g', {}, map);
        p.dot = draw('circle', { fill: INK }, p.point);
        if (p.rank) p.number = draw('text', { class: 'in', y: 5 }, p.point, p.rank);
        p.label = draw('text', {}, p.point, p.name);
        p.vector = draw('text', { class: 'quiet', x: 12, y: 22 }, p.point, numbers(p));
      }
      const asked = draw('g', {}, map);
      draw('path', { fill: ASK, d: star }, asked);
      const askedLabel = draw('text', { x: -15, y: 5, 'text-anchor': 'end' }, asked, 'stargazing gift');
      return (t, step) => {
        const r = (near[2].far + 14) * ramp(t, 18.4, 2.8), done = ramp(t, 21, 0.6), fly = ramp(t, 14.6, 1.6);
        items.forEach((p, i) => {
          const checked = ramp(t, 1.2 + i * 0.2, 0.3) * (1 - ramp(t, 5.5, 0.5)), go = ramp(t, 8.3 + i * 0.22, 1.5), hit = p.rank ? ramp(r, p.far - 4, 8) : 0;
          set(p.point, { transform: at(mix(p.listX, p.x, go), mix(p.listY, p.y, go)), opacity: (1 - 0.6 * checked) * (p.rank ? 1 : 1 - 0.55 * done) });
          set(p.dot, { r: 4 + 7 * hit });
          set(p.label, { x: mix(12, p.labelX, go) + (p.labelX > 0 ? 5 * hit : 0), y: mix(5, p.labelY, go) + (p.labelX > 0 ? 0 : 3 * hit) });
          set(p.vector, { opacity: ramp(t, 6 + i * 0.1, 0.4) * (1 - ramp(go, 0, 0.2)) });
          if (p.rank) { set(p.number, { opacity: hit }); set(p.line, { opacity: hit }); }
        });
        set(grid, { opacity: ramp(t, 7.8, 0.6) });
        set(disc, { r: r.toFixed(1) });
        set(asked, { transform: at(mix(38, question.x, fly), mix(-22, question.y, fly)), opacity: t >= 14.6 ? 1 : 0 });
        set(askedLabel, { opacity: ramp(t, 16.1, 0.5) });
        return [t > 3.9 && '0 of 12 found', '', t > 13.9 && numbers(question), t > 21 && '3 nearest'][step];
      };
    },
  },
};

/** Which there are, and what they're called. */
export const TITLES = Object.fromEntries(Object.entries(ANIMATIONS).map(([name, { title }]) => [name, title]));

const ICONS = { Pause: 'M7 5h4v14H7zM13 5h4v14h-4z', Play: 'M8 5v14l11-7z', 'Play again': 'M12 5V1L7 6l5 5V7a5 5 0 1 1-5 5H5a7 7 0 1 0 7-7z' };

export function explain(place, name) {
  const { title, ask, end, label, about, steps, play } = ANIMATIONS[name];
  const map = draw('svg', { viewBox: '0 0 360 400', role: 'img', 'aria-label': label }, place);
  const says = make('p', { className: 'says' }), found = make('span', { className: 'quiet' });
  set(says, { 'aria-live': 'polite', 'aria-atomic': true });
  const icon = document.createElementNS('http://www.w3.org/2000/svg', 'svg'), shape = draw('path', {}, icon);
  set(icon, { viewBox: '0 0 24 24', 'aria-hidden': true });
  const toggle = make('button', { type: 'button', className: 'toggle' }, icon);
  const choices = steps.map(([step]) => make('button', { type: 'button' }, step));
  const question = make('div', { className: 'question' }, make('span', {}, ...ask.map(([word, color = '']) => { const e = make('span', {}, word); e.style.color = color; return e; })), found);
  place.append(make('div', { className: 'side' }, make('h1', {}, title), says, make('div', { className: 'steps' }, toggle, ...choices), make('p', { className: 'quiet' }, about)), make('figure', {}, question, map));

  const move = play(map);
  let [t, playing, last, step] = [0, false, 0, -1];
  const show = () => {
    const now = steps.filter(([, from]) => t >= from).length - 1;
    found.textContent = move(t, now) || '';
    if (now !== step) { step = now; says.textContent = steps[now][2]; choices.forEach((b, i) => b.setAttribute('aria-pressed', i === now)); }
    const what = playing ? 'Pause' : t >= end ? 'Play again' : 'Play';
    if (toggle.title !== what) { set(toggle, { title: what, 'aria-label': what }); set(shape, { d: ICONS[what] }); }
  };
  const frame = (now) => {
    if (!playing) return;
    t = Math.min(end, t + Math.max(0, Math.min(0.05, (now - last) / 1000)));
    last = now;
    if (t >= end) playing = false;
    show();
    requestAnimationFrame(frame);
  };
  const start = () => { last = performance.now(); if (!playing) { playing = true; requestAnimationFrame(frame); } show(); };
  // For people who asked their computer for less movement, each step is a picture of how it ends.
  const still = matchMedia('(prefers-reduced-motion: reduce)').matches;
  toggle.onclick = () => { if (playing) { playing = false; show(); } else { if (t >= end) t = 0; start(); } };
  choices.forEach((b, i) => { b.onclick = () => { if (still) { playing = false; t = i === steps.length - 1 ? end : steps[i + 1][1] - 0.01; show(); } else { t = steps[i][1]; start(); } }; });
  if (still) { t = end; show(); } else start();
  return () => { playing = false; };
}
