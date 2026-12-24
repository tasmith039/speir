// The processor: Speir sends it Outlook files, or links to them, and saves what it answers. Start it, then start Speir
// with SPEIR_PROCESSORS=outlook=http://localhost:8080/
import { links, processor } from '../../node/src/processor.ts'; // In your own app: from 'speir/processor'
import { readMessage } from './outlook.ts';

const { PORT = '8080', HOST = '127.0.0.1', LINKS = '{}' } = process.env;

// The folders it may open links in, each with the headers to send there:
// LINKS='{"https://files.example.com/mail/": {"authorization": "Bearer …"}}'
const open = links(JSON.parse(LINKS));

// Either `data`, the file in base64, or `link`, where it is. The file isn't kept. Whatever else was sent with it is.
processor(async ({ data, ...rest }: { data?: string; link?: string }) => {
  if (data !== undefined) return { ...rest, ...readMessage(Buffer.from(data, 'base64')) };
  if (!rest.link) throw new Error('Send the file in "data", in base64, or where it is in "link"');
  const file = await open(rest.link);
  // Many servers answer with a page to log in on, and say that all is well.
  if (file.type === 'text/html') throw new Error(`${rest.link} gave a web page, not a file. It may need a login`);
  return { ...rest, ...readMessage(file.data) };
}).listen(Number(PORT), HOST, () => console.log(`Reading Outlook files on port ${PORT}`));
