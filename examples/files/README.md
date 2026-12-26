# Files

Drop files on a page, or give it links to them. Search what's in them, and look at them in the browser without the programs they were made with. [Try it](https://speir-demo.tsmith.workers.dev) with the files of a made-up company.

```bash
docker compose up --build    # then open http://localhost:3000
```

The first time takes a few minutes, because it also builds the program that reads AutoCAD files.

To also see and search old Office files, and to see new ones as they look on paper, add LibreOffice. That's a download of 430 MB, and it uses 100 to 150 MB of memory:

```bash
docker compose --profile office up --build
```

## What it shows

| Files | What you see |
| --- | --- |
| Outlook `.msg`, email `.eml` | The message as it looked, who and when, and the names of its attachments |
| `.pdf` | The browser's own viewer |
| Word `.docx`, `.odt`, `.rtf`, e-books `.epub` | The text with its formatting, tables and pictures |
| PowerPoint `.pptx`, `.odp` | The text, tables, pictures and notes of every slide, but not where they are on it. Charts are a table of their numbers |
| Excel `.xlsx`, `.ods`, `.csv`, `.tsv` | A tab for each sheet, with the first 1,000 rows. All of them are searched. What's hidden in the workbook stays hidden |
| Markdown, web pages | The page |
| Text, code, JSON, XML, logs, and everything else that turns out to be text | The text |
| `.jpg`, `.png`, `.gif`, `.webp`, `.svg`, `.avif`, `.bmp`, `.ico` | The picture |
| `.heic` from iPhones, `.tiff` from scanners | The picture, made into a JPG |
| `.mp3`, `.m4a`, `.wav`, `.ogg`, `.flac`, `.mp4`, `.webm`, `.mov` | A player, for what your browser can play |
| Calendars `.ics`, contacts `.vcf` | A card for each |
| CAD drawings `.dwg`, `.dxf` | Each sheet, to zoom in on. All the text in them is searched, with the names of the layers |
| CAD parts `.step`, `.iges`, `.brep`, `.fcstd` | The part in 3D, to turn around, with its size. The names of the parts are searched |
| 3D prints `.stl`, `.3mf`, `.obj`, `.ply`, `.amf`, `.off` | The same, in the colors of the filament if the file has them. A project of Bambu Studio or OrcaSlicer has a tab for each plate, with its size, time and weight, shows what was painted on, and lists the filaments |
| Sliced prints and CNC jobs `.gcode`, `.bgcode`, `.gcode.3mf`, `.nc` | What the machine does, layer by layer, with the time, weight and material |
| SolidWorks, Inventor, SketchUp | The small picture that came with the file |
| With LibreOffice: `.doc`, `.xls`, `.ppt`, Visio, Publisher, WordPerfect, and most of Apple's `.pages`, `.numbers` and `.key` | A PDF of it. Word, PowerPoint and Excel files of today have a button for this too |

Any other file is saved with its name, date and size, and can be found and downloaded. So can one that's damaged or too large, with a note that says which.

Word, Excel and PowerPoint files **with a password** ask for it when you open them. What's in them is only shown to whoever types it. The app keeps that in memory for 5 minutes after you last opened it, so the same browser tab doesn't ask again, and anybody else still has to type it. `UNLOCKED_MINUTES` changes that, and with 0 it asks every time. Neither what's in the file nor the password is written to disk or to Speir, so these files are found by their name only. Those from before 2007, and LibreOffice's own, need LibreOffice for this, and a `.ppt` that old only opens if you also turn that on, with `UNLOCK_OLD_PPT=1` before `docker compose` or for the processor. For a PDF, the browser asks.

**Macros** never run, here or in LibreOffice's container. Files that have them, such as `.xlsm`, are shown like any other, with a note, because they can run when somebody saves the original and opens it.

It finds words, not pictures of words: there's no text recognition, so a scan, a photo, a sound or a video is found by its name. It doesn't look inside `.zip` files, attachments and Outlook's `.pst` archives.

Of CAD drawings, it leaves out 3D solids and parts made with add-ons such as AutoCAD Architecture, and says so. A STEP or FreeCAD assembly that only refers to other files shows nothing of those.

## Without Docker

With Node.js 22.18 or newer:

```bash
npm install
node processor.ts &
SPEIR_PROCESSORS=files=http://localhost:8080/ SPEIR_PROCESSOR_TIMEOUT=600 ../../target/release/speir &
node app.ts ~/Documents      # saves every file in that folder first, except hidden ones
```

For `.dwg` files, install [LibreDWG](https://www.gnu.org/software/libredwg/) (`brew install libredwg`), or start the processor with `DWG2DXF=/path/to/dwg2dxf`. Without it you see the small picture that comes with most of them, and `.dxf` files work anyway.

For LibreOffice, run `docker run -p 127.0.0.1:3001:3000 gotenberg/gotenberg:8.40.0-libreoffice` and start the processor with `OFFICE=http://localhost:3001`.

## Show it to others

[The demo](https://speir-demo.tsmith.workers.dev) is this example with 3 million made-up records. To run one of your own, `demo.yml` starts it with 144 files of a small building company that doesn't exist. Most are in English, and there's one each in German, French, Spanish, Japanese and Arabic. They belong to eight projects, such as a library, a lighthouse and a footbridge, and there are about five of each type: mail, sheets, slides, floor plans, a telescope in 3D, some with a password or macros, and Word, Excel and PowerPoint files from before 2007. Nobody can add or remove any, so you can put it on the internet:

```bash
docker compose -f compose.yml -f demo.yml up --build
```

To see how fast it is with many more, start it with `RECORDS=3000000`. That adds 3 million made-up records of 3,000 more projects, without files, once, which takes some minutes and about 1.5 GB of disk. *A file*, under *Has*, leaves them out.

Without Docker, `node demo.ts demo` makes the files, `READ_ONLY=1 DEMO_PASSWORDS=demo/.passwords.json node app.ts demo` shows them, with the passwords of the ones that have one (add `VIEW_AS=demo/.people.json` and a `SPEIR_PASSWORD` to see them as other people), and `node demo-records.ts 3000000` adds the records. `READ_ONLY` works with a folder of your own too. It only stops changes: everyone who can open the page can read and download everything in it.

*See the files as*, at the top of the page, shows what [different people](#see-it-as-somebody-else) find.

*How search works*, next to the search, shows three short animations: how words are found, what comes first, and how vector search finds things by their meaning. `/#words`, `/#ranking` and `/#vectors` open them directly.

## Sort files by project

Every file can belong to a project. Its id is in the address, so `/?project=P-1002` shows only that one: its files, its counts, and a search that finds nothing else. What you add there belongs to it. Without a project in the address you see everything, and a search for a project's number, name, client or city finds the project itself too.

The search, and what's picked under *Type*, *Language*, *Has*, *Year*, *Size* and *Person*, are in the address as well, such as `/?q=roof&type=msg&type=eml&year=2026`. So you can send somebody a link to what you found.

To give a folder's files their projects, make a folder for each, named by its id, and list them in `.projects.json` next to those:

```json
{ "P-1002": { "name": "Riverside School star room", "client": "Riverside School", "city": "Riverside", "lead": "Omar Reyes", "status": "Under way" } }
```

Only `name` is needed. When projects are kept in another program, save them from there with `saveProjects` in `projects.ts`, and send `project` along with each file.

**The address isn't a lock.** Whoever can open the page can change it, and see another project. To let people see only some, give them [a key of their own](#give-people-only-their-own-files) with `where: { project: 'P-1002' }`.

## Change how it searches

*Settings*, at the top of the page, changes how much a word counts in the title, the name, the sender and so on, whether newer files come first, whether typos are forgiven and all words are needed, which words mean the same, and which choices are next to the results. A search next to it shows what each change does before it counts for anybody.

Everybody can try settings of their own in one browser tab. To save them for everybody, start the app with a password of at least 8 characters:

```bash
SETTINGS_PASSWORD=… node app.ts        # with Docker: SETTINGS_PASSWORD=… docker compose up
```

- They count from the next search on, and no file has to be saved again. Synonyms too: the app asks for the other words as well. Those have to be spelled exactly like that, so list "telescopes" if you want it next to "telescope".
- The last 11 versions are kept in an index of their own, such as `files-example-settings`, and the page can bring back an earlier one.
- Everyone who can open the page can see the settings, also the synonyms and the earlier versions.

## Links instead of files

If the files already have a place, such as a document store, save the link. The processor opens it while it's being saved, and what you search and read is the same as with a file.

List the folders it may open, each with the headers it needs there, then paste a link on the page or save a whole list, one on each line:

```bash
export LINKS='{"https://files.example.com/": {"authorization": "Bearer …"}}'
node processor.ts &
node app.ts links.txt
```

- **Only those folders are opened**, also when a link redirects. Without the list, anyone who can save a file could make the processor fetch pages from inside your network. Everyone who can save can read what's in them, though, so list no more than you need.
- **The words are as they were when you saved it.** Speir doesn't watch the link. Save it again to update it, and remove it when the file is gone.
- PDFs, pictures and the view on paper are opened again from the link when somebody looks at them. The browser plays linked sound and video straight from the link.
- **The link is saved with the file**, for "Open the original". If your links contain a secret, as signed links do, everyone who finds the file sees it.
- A link that needs a browser login, or an app of its own like a SharePoint sharing link, gives a web page instead of the file, and you get an error that says so. Give the processor a token and the address that downloads the file. For tokens that expire, `links` in `processor.ts` also takes a function that returns the headers.
- With Docker, add `LINKS` to both `files` and `app` in `compose.yml`, and `outside` to the networks of `files`.

## How it works

```
app.ts ── the file, or a link ──▶ Speir ──▶ processor.ts    opens the link, reads the file
   │                                │   ◀── kind, title, text, HTML …
   ▼                                ▼
originals/                    saves only that
```

- **`app.ts`** is the web app. It keeps the files in a folder, because Speir doesn't, and asks Speir for the record before it shows any of a file.
- **`processor.ts`** is the processor. **`read.ts`** picks the reader: `outlook.ts`, `email.ts`, `office.ts`, `text.ts`, `cards.ts`, `pictures.ts`, `drawing.ts`, `model.ts` or `gcode.ts`. **`kinds.ts`** is the list of what there is, and the place to start if you want to add one.
- **`workers.ts`** reads files in threads of their own. One that takes more than 30 seconds or 768 MB is stopped, and only that file goes without a preview.
- **`facets.ts`** counts what's next to the results: projects, types, languages, years, sizes, people, and what has attachments, a password or macros. What you pick in one of them doesn't change its own counts, so you can still pick another.
- **`language.ts`** tells the language of a file from its letters and its small words, such as "the" or "und". It knows 22, and says nothing about a file with too little text, such as a parts list. Files that you added with an older version of this example have no language until they're added again.
- **`projects.ts`** keeps what the projects are called, and finds them.
- **`people.ts`** makes a key for somebody's projects, and has the people a demo can be seen as.
- **`settings.ts`** checks and saves the settings, **`words.ts`** makes the query from them, and **`settings.js`** is their page.
- **`unlocked.ts`** keeps what's in files with a password for the tab that opened them.
- **`locked.ts`** opens files with a password, and looks for macros. **`old-ppt.ts`** does the first for PowerPoint files from before 2007.
- **`convert.ts`** asks LibreOffice for a PDF, one file at a time, and **`dwg.ts`** asks LibreDWG for a DXF.
- **`explain.js`** has the animations of *How search works*.
- **`viewer.js`** shows drawings and 3D files in the browser. They'd be too much to save in Speir, so the app asks the processor for them when somebody looks, and keeps them next to the original.

After changing how something is read, add the files again. The id comes from the file or the link, so each one replaces its earlier self.

## Give people only their own files

It has no login. To add one, let `speirFor` in `app.ts` return a `Speir` that was opened with that person's own key. Keep one for each person:

```ts
const { key } = await files.createKey({ name: 'Ann', where: { people: 'ann@example.com' } });
const hers = new Speir(SPEIR_URL, { apiKey: key });
```

Every address asks that one first, so the other files don't exist for Ann: not in the search, not as a page, a PDF, a drawing or a download. `people` has everyone a message, an appointment or a contact is about. For other files, send a field of your own along with the file, as `project` is, and add it to the fields of the index. The processor keeps what it doesn't know.

`SPEIR_KEY=… node app.ts` runs the whole app with such a key.

### See it as somebody else

A demo can show what that looks like. The page then has a list of people to pick from, such as a client with one project, somebody who runs three, and somebody new who has none. Their search, counts and files all come through a key of their own, and *How it's limited* shows the request that makes it.

```bash
node demo.ts demo
SPEIR_PASSWORD=… VIEW_AS=demo/.people.json node app.ts demo    # Speir needs the same SPEIR_PASSWORD
```

The people are in a JSON file, so you can add your own:

```json
{ "peter": { "name": "Peter Hall", "about": "A client", "projects": ["P-1003"] } }
```

**It's not a login.** Everybody who opens the page can pick anybody, or see everything. In your app, check the token of the request in `speirFor`, look up that person's projects, and return `keys.for(projects)`. `people.ts` makes the keys: one for each set of projects, which lasts 15 minutes and is used for 10. So somebody who loses a project loses its files with the next request, if you look up the projects each time.

## Showing somebody else's files

A file can contain anything, so this stands between it and the reader:

1. The processor keeps only the tags and attributes that make a page look right. Scripts, forms, frames and `onclick` are gone before it's saved.
2. The page shows it in an `<iframe sandbox>`, and `/files/…/page` sends a `Content-Security-Policy` that lets it run and load nothing. Copy both if you show the HTML in your own app. Drawings are pictures, and 3D files only numbers.
3. The browser gets the file itself only if it's a PDF, a picture, sound or video. Everything else is a download, also when it's a web page with a script in it.
4. The processor runs in a container of its own without internet or disk, and LibreOffice in another that can reach only the processor.

Pictures on the internet stay blocked until the reader asks for them, because loading one tells the sender that the message was opened.

In `compose.yml` Speir has no password, so a file that takes over the processor could read the index. Set `SPEIR_PASSWORD` for `speir` and `app` if strangers can add files.

## How well it reads

Tried on 400 files from the tests of [Apache POI](https://poi.apache.org) and [Apache Tika](https://tika.apache.org), which are there because they're difficult. 30 have no preview: 3 have a password, 17 were made to break programs like this one, and most of the others are damaged or from old versions of Apple's Pages.

Half of the Word, PowerPoint and Excel files of today took under 40 ms and the slowest 1.1 seconds. For those that need LibreOffice that's under 0.2 seconds and 2.8. In the ones both can read, it found 99% of the words that LibreOffice prints. The rest is mostly in drawings.

CAD and 3D files were tried on the 1,108 that LibreDWG, ezdxf, PrusaSlicer, Bambu Studio, three.js and others test with:

- **Drawings**: all 187 `.dwg` files could be read, and 139 of them have something to draw. Next to AutoCAD's own `.dxf` of the same drawing, 543 of 555 words were there. Of the `.dxf` files, it found 2,216 of the 2,230 words that [ezdxf](https://ezdxf.mozman.at) finds.
- **3D files**: 366 of 378 could be read. The other 12 are empty, damaged or only have lines. Where [trimesh](https://trimesh.org) could read them too, 265 of 271 have the same size. The others are in inches or centimeters, or have shapes that only tell the slicer something.
- **Speed**: a drawing takes up to 0.4 seconds, and the slowest STEP file, of 2.4 MB, 1.8.

```bash
npm test    # needs the server: cargo build --release
```

The tests make their own files, among them thousands of damaged ones, small ones that ask for endless work, and web pages, emails and documents that try to run a script.

Everything it's built on is open source: [officeparser](https://github.com/harshankur/officeParser), [sharp](https://sharp.pixelplumbing.com), [Gotenberg](https://gotenberg.dev) and the others in `package.json`. All of it may be used in commercial products. The decoders for pictures, libheif and libvips, and OpenCascade, for STEP files, are LGPL, and ical.js, for calendars and contacts, is MPL. The rest is MIT, BSD, ISC or Apache. LibreDWG is GPL, so it isn't part of this: it's a program of its own that you install, or that Docker builds for you. If you hand out an image with it, the GPL applies to that copy of LibreDWG.
