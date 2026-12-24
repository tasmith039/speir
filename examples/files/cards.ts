// Appointments (.ics) and contacts (.vcf).
import ICAL from 'ical.js';
import type { Page } from './read.ts';
import { clean, escape, words } from './safe.ts';
import { decode } from './text.ts';

/** Exports of a whole calendar or address book have thousands. All of them are searched. */
const SHOWN = 500;

type Line = [name: string, text: string | undefined];
const card = (title: string, lines: Line[], before = '') => `<article class="card">${before}<h2>${escape(title)}</h2><dl>${lines.map(([name, text]) => (text ? `<dt>${name}</dt><dd>${escape(text).replace(/\n/g, '<br>')}</dd>` : '')).join('')}</dl></article>`;

function page(cards: string[], many: string, title: string): Page {
  if (!cards.length) throw new Error('There is nothing in it');
  return { title: cards.length === 1 ? title : `${cards.length.toLocaleString('en')} ${many}`, text: words(cards.join('\n')), html: clean(cards.slice(0, SHOWN).join('')), ...(cards.length > SHOWN && { note: `Only the first ${SHOWN} are shown. All of them are searched` }) };
}

const read = (text: string, name: string) => {
  const found = ICAL.parse(text) as any[];
  return (Array.isArray(found[0]) ? found : [found]).map((c) => new ICAL.Component(c)).filter((c) => c.name === name);
};
const value = (c: ICAL.Component, name: string) => String(c.getFirstPropertyValue(name) ?? '').trim();

export function readCalendar(text: string): Page {
  ICAL.TimezoneService.reset(); // One file mustn't change what a time zone means in the next.
  const people = new Set<string>();
  const dates: Date[] = [];
  let title = '';
  const cards = read(text, 'vcalendar').flatMap((calendar) => {
    for (const zone of calendar.getAllSubcomponents('vtimezone')) ICAL.TimezoneService.register(zone);
    return calendar.getAllSubcomponents('vevent').map((c) => {
      const event = new ICAL.Event(c, { exceptions: [] }); // Or it looks for them in the whole calendar, for every appointment.
      const [start, end] = [event.startDate, event.endDate];
      if (start) dates.push(start.toJSDate());
      const who = (p: ICAL.Property) => {
        const address = String(p.getFirstValue()).replace(/^mailto:/i, '');
        if (address.includes('@')) people.add(address.toLowerCase());
        return [p.getFirstParameter('cn'), address].filter((s, i, all) => s && all.indexOf(s) === i).join(', ');
      };
      const all = (name: string) => c.getAllProperties(name).map(who).join('\n');
      title ||= value(c, 'summary');
      return card(value(c, 'summary') || 'No title', [
        ['When', start && [moment(start, end), zoneOf(c), repeats(c)].filter(Boolean).join('\n')],
        ['Where', value(c, 'location')], ['Organizer', all('organizer')], ['Invited', all('attendee')], ['Notes', value(c, 'description')],
      ]);
    });
  });
  const date = dates.filter((d) => !Number.isNaN(d.getTime())).sort((a, b) => a.getTime() - b.getTime())[0];
  return { ...page(cards, 'appointments', title), people: [...people], ...(date && { date: date.toISOString() }) };
}

const [DAY, TIME, BOTH] = ([{ dateStyle: 'full' }, { timeStyle: 'short' }, { dateStyle: 'full', timeStyle: 'short' }] as const).map((o) => new Intl.DateTimeFormat('en-GB', { timeZone: 'UTC', ...o })) as [Intl.DateTimeFormat, Intl.DateTimeFormat, Intl.DateTimeFormat];

/** In the time zone of the appointment, which is the only one it's sure of. */
function moment(start: ICAL.Time, end: ICAL.Time | null): string {
  const at = (t: ICAL.Time) => new Date(Date.UTC(t.year, t.month - 1, t.day, t.hour, t.minute));
  const from = at(start);
  if (start.isDate) {
    const last = end && new Date(at(end).getTime() - 86_400_000); // It ends at the start of the day after.
    return DAY.format(from) + (last && last > from ? ` to ${DAY.format(last)}` : '');
  }
  const to = end && at(end);
  const sameDay = !!to && DAY.format(to) === DAY.format(from);
  return BOTH.format(from) + (to && to > from ? ` to ${(sameDay ? TIME : BOTH).format(to)}` : '');
}

function zoneOf(c: ICAL.Component): string {
  const start = c.getFirstProperty('dtstart');
  const zone = start?.getFirstParameter('tzid');
  return zone ? `Time zone: ${zone}` : /Z$/.test(String(start?.getFirstValue() ?? '')) ? 'Time zone: UTC' : '';
}

function repeats(c: ICAL.Component): string {
  const rule = c.getFirstPropertyValue('rrule') as unknown as ICAL.Recur | null;
  const unit = ({ DAILY: 'day', WEEKLY: 'week', MONTHLY: 'month', YEARLY: 'year' } as Record<string, string>)[rule?.freq ?? ''];
  if (!rule || !unit) return rule ? 'Repeats' : '';
  return `Repeats every ${rule.interval > 1 ? `${rule.interval} ${unit}s` : unit}${rule.until ? ` until ${moment(Object.assign(rule.until.clone(), { isDate: true }), null)}` : rule.count ? `, ${rule.count} times` : ''}`;
}

export function readContacts(text: string): Page {
  const people: string[] = [];
  let title = '';
  const cards = read(modern(text), 'vcard').map((c) => {
    const all = (name: string) => c.getAllProperties(name).flatMap((p) => {
      const parts = [p.getFirstValue()].flat(3).map((v) => String(v ?? '').trim()).filter(Boolean).join(', ').replace(/^(tel|mailto):/i, '');
      const type = [p.getFirstParameter('type') ?? []].flat().join(', ').toLowerCase().replace(/\b(pref|internet|voice)\b(, )?/g, '').replace(/, $/, '');
      return parts ? [parts + (type ? ` (${type})` : '')] : [];
    }).join('\n');
    const name = value(c, 'fn') || all('n') || all('org') || all('email') || 'No name';
    title ||= name;
    for (const p of c.getAllProperties('email')) people.push(String(p.getFirstValue()).toLowerCase());
    return card(name, [['Organisation', all('org')], ['Role', all('title') || all('role')], ['Phone', all('tel')], ['Email', all('email')], ['Address', all('adr')], ['Website', all('url')], ['Birthday', value(c, 'bday')], ['Notes', value(c, 'note')]], photo(c));
  });
  return { ...page(cards, 'contacts', title), people: [...new Set(people)] };
}

/** Old phones write `TEL;CELL:` and `NOTE;ENCODING=QUOTED-PRINTABLE:`, which nothing does any more. */
function modern(text: string): string {
  if (!/^VERSION:2\.1\s*$/im.test(text)) return text;
  return text.replace(/\r\n?/g, '\n').replace(/^([A-Z.-]+(?:;[^:\n]*)?;ENCODING=QUOTED-PRINTABLE[^:\n]*:)((?:.*=\n)*.*)$/gim, (_, start: string, coded: string) => {
    const bytes = Buffer.from(coded.replace(/=\n/g, '').replace(/=([0-9A-F]{2})/gi, (_, hex) => String.fromCharCode(parseInt(hex, 16))), 'latin1');
    return start.replace(/;(ENCODING|CHARSET)=[^;:]*/gi, '') + (decode(bytes) ?? '').replace(/\r?\n/g, '\\n');
  }).replace(/^[A-Z.-]+;[^:\n]*:/gim, (start) => start.replace(/;(?!\w+=)([^;:]+)/g, (_, type: string) => (/^BASE64$/i.test(type) ? ';ENCODING=b' : `;TYPE=${type}`)).replace(/ENCODING=BASE64/i, 'ENCODING=b'));
}

function photo(c: ICAL.Component): string {
  const p = c.getFirstProperty('photo');
  const data = String(p?.getFirstValue() ?? '').replace(/\s/g, '');
  const type = String(p?.getFirstParameter('type') ?? '').toLowerCase().replace(/^image\//, '').replace('jpg', 'jpeg');
  const src = data.startsWith('data:image/') ? data : /^(jpeg|png|gif)$/.test(type) && /^[a-z0-9+/=]+$/i.test(data) ? `data:image/${type};base64,${data}` : '';
  return src && src.length < 1_500_000 ? `<img src="${escape(src)}" alt="">` : '';
}
