// Pictures that browsers can't show, or that are too large to put in a page.
import { createRequire } from 'node:module';
import sharp, { type Sharp } from 'sharp';
import type { Page } from './read.ts';

/** The longest side of a picture in a page, in pixels. */
const SIDE = 1600;
/** Larger pictures than this are made smaller, in bytes. */
const SMALL = 300_000;
/** What a picture may be when it's unpacked, in pixels. A small file can say that it's enormous. */
const PIXELS = 200_000_000;
/** Scans and faxes have many pages in one file. */
const PAGES = 10;

sharp.cache(false); // Every file is another one.

const options = { limitInputPixels: PIXELS, failOn: 'none' } as const;
const jpeg = async (image: Sharp) => `data:image/jpeg;base64,${(await image.rotate().resize(SIDE, SIDE, { fit: 'inside', withoutEnlargement: true }).flatten({ background: '#fff' }).jpeg({ quality: 80 }).toBuffer()).toString('base64')}`;

/** For in a page: as it is when it's small and every browser knows it, or else as JPG. */
export async function asPicture(data: Buffer, type: string): Promise<string | undefined> {
  if (/^image\/(png|gif|webp|bmp|jpeg)$/.test(type) && data.length <= SMALL) return `data:${type};base64,${data.toString('base64')}`;
  return /^image\/(png|gif|webp|jpeg|tiff)$/.test(type) ? jpeg(sharp(data, options)) : undefined;
}

export async function readPicture(file: Buffer): Promise<Page> {
  const pictures: string[] = [];
  let pages = 1;
  if (file.toString('latin1', 4, 8) === 'ftyp') {
    pictures.push(await jpeg(await heic(file)));
  } else {
    pages = (await sharp(file, options).metadata()).pages ?? 1;
    for (let page = 0; page < Math.min(pages, PAGES); page++) pictures.push(await jpeg(sharp(file, { ...options, page })));
  }
  return { text: '', html: pictures.map((p) => `<p><img src="${p}" alt=""></p>`).join(''), ...(pages > PAGES && { note: `Only the first ${PAGES} of ${pages} pages are shown` }) };
}

/** HEIC needs a decoder of its own, because the one sharp comes with leaves it out over patents. */
async function heic(file: Buffer): Promise<Sharp> {
  const { HeifDecoder } = createRequire(import.meta.url)('libheif-js/wasm-bundle') as { HeifDecoder: new () => { decode(file: Buffer): HeifImage[] } };
  const [image] = new HeifDecoder().decode(file);
  if (!image) throw new Error('There is no picture in it');
  const [width, height] = [image.get_width(), image.get_height()];
  if (width * height > PIXELS / 4) throw new Error('The picture is too large');
  const data = new Uint8ClampedArray(width * height * 4);
  await new Promise<void>((done, fail) => image.display({ data, width, height }, (shown) => (shown ? done() : fail(new Error('The picture is damaged')))));
  return sharp(data, { raw: { width, height, channels: 4 } });
}
interface HeifImage {
  get_width(): number;
  get_height(): number;
  display(to: { data: Uint8ClampedArray; width: number; height: number }, done: (shown: object | null) => void): void;
}
