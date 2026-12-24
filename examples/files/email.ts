// What's in an .eml file, which is how most other mail programs save a message.
import PostalMime, { type Address } from 'postal-mime';
import { addresses, LARGEST, type Mail, type Person, tidy } from './outlook.ts';
import { clean, words } from './safe.ts';

export async function readEmail(file: Buffer): Promise<Mail> {
  const m = await PostalMime.parse(file, { attachmentEncoding: 'arraybuffer', maxNestingDepth: 50 });
  if (!m.headers.some((h) => /^(from|date|received|message-id|subject)$/.test(h.key))) throw new Error('That isn\'t an email');
  const people = (list: Address[] = []): Person[] => list.flatMap((a) => (a.group ? people(a.group) : [{ name: a.name || a.address || '', ...(a.address && { email: a.address }) }]));
  const [from] = people(m.from && [m.from]);
  const [to, cc] = [people(m.to), people(m.cc)];
  const sent = new Date(m.date ?? NaN);

  const shown = new Set<object>();
  const html = m.html && clean(m.html, (id) => {
    const a = m.attachments.find((a) => a.contentId?.replace(/^<|>$/g, '') === id);
    const data = a && Buffer.from(a.content as ArrayBuffer);
    if (!data || data.length > LARGEST || !/^image\/(png|gif|webp|bmp|jpeg)$/.test(a.mimeType)) return undefined;
    shown.add(a);
    return `data:${a.mimeType};base64,${data.toString('base64')}`;
  });
  return {
    title: m.subject ?? '',
    ...(from && { from }), to, cc,
    people: addresses(...(from ? [from] : []), ...to, ...cc),
    ...(!Number.isNaN(sent.getTime()) && { date: sent.toISOString() }),
    text: tidy(m.text?.trim() ? m.text : m.html ? words(m.html) : ''),
    ...(html && { html }),
    attachments: m.attachments.filter((a) => !shown.has(a)).map((a) => ({ name: a.filename || 'unnamed', size: (a.content as ArrayBuffer).byteLength })),
  };
}
