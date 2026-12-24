// Which files there are, and who makes their preview.

export type Kind = 'mail' | 'document' | 'slides' | 'sheet' | 'pdf' | 'drawing' | 'model' | 'text' | 'picture' | 'sound' | 'video' | 'event' | 'contact' | 'other';

export interface Format {
  kind: Kind;
  /** The browser shows the file itself, `read.ts` makes a page of it, or LibreOffice makes a PDF of it. */
  by: 'browser' | 'us' | 'libreoffice';
  /** LibreOffice can show it as it looks on paper. */
  exact?: boolean;
}

const FORMATS = new Map<string, Format>();
const add = (names: string, format: Format) => { for (const name of names.split(' ')) FORMATS.set(name, format); };

add('msg eml', { kind: 'mail', by: 'us' });
add('docx docm dotx dotm odt ott rtf', { kind: 'document', by: 'us', exact: true });
add('pptx pptm ppsx ppsm potx potm odp otp', { kind: 'slides', by: 'us', exact: true });
add('xlsx xlsm xltx xltm ods ots', { kind: 'sheet', by: 'us', exact: true });
add('epub', { kind: 'document', by: 'us' });
add('csv tsv', { kind: 'sheet', by: 'us' });
add('md markdown html htm xhtml', { kind: 'document', by: 'us' });
add('ics', { kind: 'event', by: 'us' });
add('vcf', { kind: 'contact', by: 'us' });
add('heic heif tif tiff', { kind: 'picture', by: 'us' });
add('dxf dwg', { kind: 'drawing', by: 'us' });
add('step stp iges igs brep brp fcstd stl 3mf obj ply off amf', { kind: 'model', by: 'us' });
add('gcode gco bgcode nc ngc cnc tap', { kind: 'model', by: 'us' });
// Only the picture that's in them can be shown, if there is one.
add('sldprt sldasm ipt iam skp', { kind: 'model', by: 'us' });
add('slddrw idw', { kind: 'drawing', by: 'us' });
add('txt log json xml yaml yml', { kind: 'text', by: 'us' }); // And everything else that turns out to be text.

add('pdf', { kind: 'pdf', by: 'browser' });
add('jpg jpeg png gif webp svg bmp avif ico', { kind: 'picture', by: 'browser' });
add('mp3 m4a aac wav ogg oga opus flac weba', { kind: 'sound', by: 'browser' });
add('mp4 m4v webm mov ogv mkv', { kind: 'video', by: 'browser' });

add('doc dot wps wpd pages pub', { kind: 'document', by: 'libreoffice', exact: true });
add('ppt pps pot key', { kind: 'slides', by: 'libreoffice', exact: true });
add('xls xlt xlsb numbers', { kind: 'sheet', by: 'libreoffice', exact: true });
add('vsd vsdx vsdm odg emf wmf', { kind: 'drawing', by: 'libreoffice', exact: true });

/** What servers call these files. The browser only gets a file to show if it's in here. */
const TYPES: Record<string, string> = {
  pdf: 'application/pdf', jpg: 'image/jpeg', jpeg: 'image/jpeg', png: 'image/png', gif: 'image/gif', webp: 'image/webp', svg: 'image/svg+xml', bmp: 'image/bmp', avif: 'image/avif', ico: 'image/x-icon',
  mp3: 'audio/mpeg', m4a: 'audio/mp4', aac: 'audio/aac', wav: 'audio/wav', ogg: 'audio/ogg', oga: 'audio/ogg', opus: 'audio/ogg', flac: 'audio/flac', weba: 'audio/webm',
  mp4: 'video/mp4', m4v: 'video/mp4', webm: 'video/webm', mov: 'video/quicktime', ogv: 'video/ogg', mkv: 'video/matroska',
  msg: 'application/vnd.ms-outlook', eml: 'message/rfc822', doc: 'application/msword', xls: 'application/vnd.ms-excel', ppt: 'application/vnd.ms-powerpoint', vsd: 'application/vnd.visio', pub: 'application/x-mspublisher',
  rtf: 'application/rtf', csv: 'text/csv', md: 'text/markdown', html: 'text/html', ics: 'text/calendar', vcf: 'text/vcard', heic: 'image/heic', tif: 'image/tiff',
  dwg: 'image/vnd.dwg', dxf: 'image/vnd.dxf', step: 'model/step', stl: 'model/stl', '3mf': 'model/3mf', obj: 'model/obj',
};

/** `plan.DOCX` is `docx`. */
export const endingOf = (name: string) => /\.([a-z0-9]{1,12})$/i.exec(name)?.[1]?.toLowerCase() ?? '';
export const formatOf = (name: string): Format | undefined => FORMATS.get(endingOf(name));
/** What to tell the browser a file is, for the ones it may show. */
export const typeOf = (name: string): string | undefined => (formatOf(name)?.by === 'browser' ? TYPES[endingOf(name)] : undefined);
/** For links that don't end in a file name. */
export const endingFor = (type: string): string | undefined => Object.keys(TYPES).find((e) => TYPES[e] === type);
