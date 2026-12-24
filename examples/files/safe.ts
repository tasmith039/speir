// Makes HTML from a stranger safe to show.
import { Parser } from 'htmlparser2';
import sanitize from 'sanitize-html';

/**
 * Only what's needed to look right: no scripts, forms, frames or event handlers. Pictures and styles can still point to
 * the internet, and loading those tells whoever made the file that it was read. The page that shows it has to block
 * that: see `show` in app.ts. `picture` finds the ones that come with the file.
 */
export function clean(html: string, picture: (id: string) => string | undefined = () => undefined): string {
  return sanitize(html, {
    allowedTags: ['a', 'abbr', 'address', 'article', 'aside', 'b', 'big', 'blockquote', 'br', 'caption', 'center', 'cite', 'code', 'col', 'colgroup', 'dd', 'del', 'details', 'div', 'dl', 'dt', 'em', 'figcaption', 'figure', 'font', 'footer', 'h1', 'h2', 'h3', 'h4', 'h5', 'h6', 'header', 'hr', 'i', 'img', 'ins', 'kbd', 'li', 'main', 'mark', 'nav', 'ol', 'p', 'pre', 'q', 's', 'samp', 'section', 'small', 'span', 'strike', 'strong', 'style', 'sub', 'summary', 'sup', 'table', 'tbody', 'td', 'tfoot', 'th', 'thead', 'tr', 'tt', 'u', 'ul', 'var', 'wbr'],
    allowVulnerableTags: true, // For <style>, which Outlook puts the fonts and margins in.
    allowedAttributes: { '*': ['align', 'bgcolor', 'border', 'cellpadding', 'cellspacing', 'class', 'color', 'colspan', 'dir', 'face', 'height', 'id', 'lang', 'nowrap', 'rowspan', 'size', 'start', 'style', 'title', 'type', 'valign', 'value', 'width'], a: ['href', 'target', 'rel'], img: ['src', 'alt'] },
    parseStyleAttributes: false,
    allowedSchemes: ['http', 'https', 'mailto', 'tel'],
    allowedSchemesByTag: { img: ['data', 'http', 'https'] },
    nonTextTags: ['script', 'title', 'textarea', 'option', 'noscript', 'xml'],
    transformTags: {
      // Links to another file next to this one lead nowhere here.
      a: (tagName, { href = '', target: _target, rel: _rel, ...attribs }) => ({ tagName, attribs: { ...attribs, ...(href.startsWith('#') ? { href } : /^\s*(https?:|mailto:|tel:)/i.test(href) && { href, target: '_blank', rel: 'noopener noreferrer' }) } }),
      img: (tagName, { src = '', ...attribs }) => {
        const found = /^(https?:|data:image\/(png|gif|webp|bmp|jpeg);)/i.test(src) ? src : picture(src.replace(/^cid:/i, ''));
        return { tagName, attribs: { ...attribs, ...(found && { src: found }) } };
      },
    },
  }).trim();
}

/** The words of a page, without its styles and scripts. */
export function words(html: string): string {
  let text = '';
  let hidden = 0;
  const isHidden = (tag: string) => ['style', 'script', 'title', 'head'].includes(tag);
  const parser = new Parser({
    onopentag: (tag) => { if (isHidden(tag)) hidden++; else if (tag === 'br') text += '\n'; },
    ontext: (t) => { if (!hidden) text += t.replace(/\s+/g, ' '); },
    onclosetag: (tag) => { if (isHidden(tag)) hidden--; else if (/^(p|div|tr|li|h\d|table|blockquote|section|dd|dt|pre)$/.test(tag)) text += '\n'; else if (tag === 'td' || tag === 'th') text += ' '; },
  });
  parser.end(html);
  return text.replace(/[^\S\n]+/g, ' ').replace(/ ?\n ?/g, '\n').replace(/\n{3,}/g, '\n\n').trim();
}

/** Text to put in HTML, between tags or in an attribute. */
export const escape = (text: string) => text.replace(/[&<>"]/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' })[c]!);
