// The page to change how search works, with what a search finds now next to what it would find. Like viewer.js, it takes a
// place on the page to fill, and returns a function that clears up.

const make = (tag, properties = {}, ...inside) => { const e = Object.assign(document.createElement(tag), properties); e.append(...inside); return e; };
const button = (text, onclick, label) => { const b = make('button', { type: 'button', className: 'add', onclick }, text); if (label) b.setAttribute('aria-label', label); return b; };

const PLACES = { title: 'Title or subject', name: 'Words in the file name', file: 'The whole file name', from: 'Sender', to: 'Recipient', attachments: 'Names of attachments', text: 'What\'s in the file' };
const NEWER = { off: 'No', little: 'A little', lot: 'A lot' };
const MATCH = { all: 'All the words', any: 'Any of them' };
const FIRST = 10;

const same = (a, b) => JSON.stringify(a) === JSON.stringify(b);
/** One line for each group, as people write them. */
const linesOf = (synonyms) => synonyms.map((words) => words.join(', ')).join('\n');
const synonymsOf = (lines) => lines.split('\n').map((line) => line.split(',').map((w) => w.trim()).filter(Boolean)).filter((words) => words.length);

/** `tried` keeps settings for this tab only, `nameOf` and `typeOf` say what to call a file, and `leave` goes back to the files. */
export function settings(place, { ask, query, project, tried, nameOf, typeOf, leave }) {
  let given; // What the server says: the settings that everybody has, and whether they can be changed.
  let mine;
  let [typing, latest, gone] = [undefined, 0, false];

  const form = make('form', { className: 'knobs', onsubmit: (e) => e.preventDefault() });
  const said = make('p', { className: 'quiet' });
  said.setAttribute('role', 'status');
  const box = make('input', { type: 'search', value: query, placeholder: 'Try a search' });
  box.setAttribute('aria-label', 'Try a search');
  const [before, after] = [make('section'), make('section')];
  const sum = make('p', { className: 'quiet' });
  sum.setAttribute('role', 'status');
  const bar = make('div', { className: 'bar' });
  place.replaceChildren(form, make('div', { className: 'preview' }, box, sum, make('div', { className: 'both' }, before, after)), bar);

  const changed = () => { bars(); clearTimeout(typing); typing = setTimeout(preview, 250); };
  box.oninput = changed;

  const group = (title, ...inside) => make('fieldset', {}, make('legend', {}, title), ...inside);
  const choice = (name, all) => make('div', { className: 'choice' }, ...Object.entries(all).map(([value, text]) => make('label', {}, make('input', { type: 'radio', name, checked: mine[name] === value, onchange: () => { mine[name] = value; changed(); } }), ` ${text}`)));

  function weights() {
    return Object.entries(PLACES).map(([key, text]) => {
      const says = () => (mine.weights[key] ? String(mine.weights[key]) : 'Not searched');
      const shown = make('output', {}, says());
      const slide = make('input', { type: 'range', min: 0, max: 10, step: 1, value: mine.weights[key], oninput: () => { mine.weights[key] = Number(slide.value); shown.textContent = says(); slide.setAttribute('aria-valuetext', says()); changed(); } });
      slide.setAttribute('aria-valuetext', says());
      return make('label', { className: 'weight' }, make('span', {}, text), slide, shown);
    });
  }

  function facets() {
    const holds = make('div');
    const draw = (focus) => {
      const hidden = Object.keys(given.facets).filter((name) => !mine.facets.some((f) => f.name === name));
      const move = (i, by) => { const [f] = mine.facets.splice(i, 1); mine.facets.splice(i + by, 0, f); draw(`${f.name} ${by}`); changed(); };
      holds.replaceChildren(...mine.facets.map((f, i) => {
        const label = given.facets[f.name];
        const many = make('input', { type: 'number', min: 1, max: 20, value: f.values, oninput: () => { f.values = Number(many.value); changed(); } });
        many.setAttribute('aria-label', `How many values ${label} shows at first`);
        const [up, down] = [button('↑', () => move(i, -1), `Move ${label} up`), button('↓', () => move(i, 1), `Move ${label} down`)];
        [up.disabled, down.disabled] = [i === 0, i === mine.facets.length - 1];
        [up.dataset.at, down.dataset.at] = [`${f.name} -1`, `${f.name} 1`];
        return make('div', { className: 'facet' }, make('label', {}, make('input', { type: 'checkbox', checked: true, onchange: () => { mine.facets.splice(i, 1); draw(f.name); changed(); } }), ` ${label}`), many, up, down);
      }), ...hidden.map((name) => {
        const box = make('input', { type: 'checkbox', checked: false, onchange: () => { mine.facets.push({ name, values: 6 }); draw(name); changed(); } });
        box.dataset.at = name;
        return make('div', { className: 'facet' }, make('label', {}, box, ` ${given.facets[name]}`));
      }));
      // The rows are new, and people use the keyboard too.
      if (focus) (holds.querySelector(`[data-at="${focus}"]:not(:disabled)`) ?? holds.querySelector('input')).focus();
    };
    draw();
    return holds;
  }

  function fill() {
    const words = make('textarea', { rows: 5, value: linesOf(mine.synonyms), placeholder: 'scope, telescope\ntv, television, flat screen', oninput: () => { mine.synonyms = synonymsOf(words.value); changed(); } });
    words.setAttribute('aria-label', 'Words that mean the same, one group on each line');
    const typos = make('input', { type: 'checkbox', checked: mine.typos, onchange: () => { mine.typos = typos.checked; changed(); } });
    const when = (at) => new Date(at).toLocaleString([], { dateStyle: 'medium', timeStyle: 'short' });
    form.replaceChildren(
      make('h1', {}, 'Settings'),
      make('p', { className: 'quiet' }, 'Change something, and see next to it what that does to a search.'),
      group('Where words count most', ...weights()),
      group('Newer files first', choice('newer', NEWER)),
      group('A file needs', choice('match', MATCH), make('label', {}, typos, ' Forgive typos')),
      group('Words that mean the same', make('p', { className: 'quiet' }, 'One group on each line, with commas. Whoever types one of them finds the others too.'), words),
      group('Next to the results', make('p', { className: 'quiet' }, 'Which choices there are, in which order, and how many values each shows before "more".'), facets()),
      ...(given.versions.length > 1 || (given.versions.length && !same(given.versions[0].settings, given.defaults)) ? [group('Earlier versions', make('p', { className: 'quiet' }, 'This fills them in here. They only count once you save them.'),
        make('ul', {}, ...given.versions.slice(1).map((v) => make('li', {}, button(when(v.at), () => put(v.settings)))), make('li', {}, button('The normal settings', () => put(given.defaults)))))] : []),
    );
    changed();
  }
  const put = (all) => { mine = structuredClone(all); fill(); };

  function bars(typed) {
    if (typed && given.canSave) {
      const word = make('input', { type: 'password', autocomplete: 'current-password', required: true });
      const go = make('button', { className: 'add' }, 'Save');
      const save = make('form', { onsubmit: async (e) => {
        e.preventDefault();
        go.disabled = true;
        try {
          await ask('/settings', { method: 'POST', body: JSON.stringify({ password: word.value, settings: mine, version: given.version }) });
          tried.forget();
          given = await ask('/settings');
          if (gone) return;
          put(given.settings);
          said.textContent = 'Saved. Everybody gets them from the next search on.';
        } catch (e) { said.textContent = `${e.message}.`; go.disabled = false; word.select(); }
      } }, make('label', {}, 'Settings password ', word), ' ', go, ' ', button('Cancel', () => bars()));
      said.textContent = '';
      bar.replaceChildren(save, said);
      word.focus();
      return;
    }
    const here = button('Use them in this tab', () => { if (same(mine, given.settings)) tried.forget(); else tried.keep(mine); leave(); });
    const save = button('Save for everybody', () => bars(true));
    const normal = button('Back to the normal settings', () => put(given.defaults));
    const asSaved = same(mine, given.settings);
    [save.disabled, normal.disabled] = [asSaved, same(mine, given.defaults)];
    said.textContent = given.canSave ? '' : 'Only you see what you change. Saving for everybody isn\'t possible here.';
    bar.replaceChildren(here, ...(given.canSave ? [save] : []), normal, said);
  }

  function column(where, title, { total, hits }, others) {
    const place = new Map(others?.map((h, i) => [h.id, i]));
    let moved = 0;
    const rows = hits.slice(0, FIRST).map(({ id, record }, i) => {
      const was = place.get(id);
      const how = !others || was === i ? '' : was === undefined ? 'New' : was > i ? `↑ ${was - i}` : `↓ ${i - was}`;
      if (how) moved++;
      const mark = make('span', { className: how.startsWith('↓') ? 'down' : 'up' }, how);
      if (/^[↑↓]/.test(how)) mark.setAttribute('aria-label', `${was > i ? 'up' : 'down'} ${Math.abs(was - i)}`);
      return make('li', {}, make('b', {}, nameOf(record)), make('span', { className: 'quiet' }, [typeOf(record.ending), record.date && new Date(record.date).toLocaleDateString([], { dateStyle: 'medium' })].filter(Boolean).join(' · ')), mark);
    });
    where.replaceChildren(make('h2', {}, title), make('p', { className: 'quiet' }, `${total.toLocaleString()} ${total === 1 ? 'file' : 'files'}`), rows.length ? make('ol', {}, ...rows) : make('p', {}, 'Nothing'));
    return moved;
  }

  async function preview() {
    const id = ++latest;
    if (!box.value.trim()) { sum.textContent = 'Type something to see what it finds.'; before.replaceChildren(); after.replaceChildren(); return; }
    try {
      const at = `/search?${new URLSearchParams({ q: box.value, alone: 1, ...(project && { project }) })}`;
      const [now, then] = await Promise.all([ask(at), ask(at, { method: 'POST', body: JSON.stringify({ settings: mine }) })]);
      if (id !== latest || gone) return;
      column(before, 'Now', now);
      const moved = column(after, 'With your changes', then, now.hits);
      sum.textContent = same(mine, given.settings) ? 'You haven\'t changed anything yet.' : moved ? `${moved} of the first ${Math.min(FIRST, then.hits.length)} are in another place. New means it wasn't among the first 100.` : now.total === then.total ? 'These changes make no difference for this search.' : 'The first ones stay the same, but it finds another number of files.';
    } catch (e) { if (id === latest) sum.textContent = `${e.message}.`; }
  }

  form.append('Loading…');
  ask('/settings').then((all) => { if (gone) return; given = all; put(tried.now() ?? given.settings); }, (e) => { form.replaceChildren(e.message); });
  return () => { gone = true; clearTimeout(typing); };
}
