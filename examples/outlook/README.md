# Outlook messages

Drop Outlook `.msg` files on a page, or give it links to them, search them, and read them in the browser as they looked in Outlook.

```bash
docker compose up --build    # then open http://localhost:3000
```

Without Docker, with Node.js 22.18 or newer:

```bash
npm install
node processor.ts &
SPEIR_PROCESSORS=outlook=http://localhost:8080/ ../../target/release/speir &
node app.ts ~/old-mail       # saves every .msg file in that folder first
```

## Links instead of files

If the files already have a place, such as a document store, save the link. The processor opens it while the message is being saved, and what you search and read is the same as with a file.

List the folders it may open, each with the headers it needs there, then paste a link on the page or save a whole list, one on each line:

```bash
LINKS='{"https://files.example.com/mail/": {"authorization": "Bearer …"}}' node processor.ts &
node app.ts links.txt
```

- **Only those folders are opened**, also when a link redirects. Without the list, anyone who can save a message could make the processor fetch pages from inside your network. Everyone who can save can read what's in them, though, so list no more than you need.
- **The message is as it was when you saved it.** Speir doesn't watch the link. Save it again to update it, and delete the message when the file is gone.
- **The link is saved with the message**, for "Open the original". If your links contain a secret, as signed links do, everyone who finds the message sees it.
- A link that needs a browser login, or an app of its own like a SharePoint sharing link, gives a web page instead of the file, and you get an error that says so. Give the processor a token and the address that downloads the file. For tokens that expire, `links` in `processor.ts` also takes a function that returns the headers.
- With Docker, add `LINKS` to the `outlook` service in `compose.yml`, and `outside` to its networks.

## How it works

```
app.ts ── the file, or a link ──▶ Speir ──▶ processor.ts    opens the link, reads the file
                                    │   ◀── subject, people, text, HTML …
                                    ▼
                              saves only that
```

- **`outlook.ts`** reads the file. Outlook keeps the HTML as text, as bytes or, most often, packed inside RTF, and it finds all three. Pictures inside the message become part of the HTML, up to 1 MB each.
- **`processor.ts`** is the processor: a few lines around that.
- **`app.ts`** is the web app. `mails.put(id, { file, data })` or `mails.put(id, { link })` saves a message, and `mails.search(…)` finds them.

The file itself isn't saved, so keep the originals. To read them again after changing `outlook.ts`, save them again: the id comes from the file or the link, so each one replaces its earlier self.

## Showing somebody else's HTML

An email can contain anything, so three things stand between it and the reader:

1. The processor keeps only the tags and attributes that make a message look right. Scripts, forms, frames and `onclick` are gone before it's saved.
2. The page shows it in an `<iframe sandbox>`, and `/messages/…` sends a `Content-Security-Policy` that lets it run and load nothing. Copy both if you show the HTML in your own app.
3. The processor runs in a container of its own without internet or disk.

Pictures on the internet stay blocked until the reader asks for them, because loading one tells the sender that the message was opened.

## What it doesn't do

- A message written as Rich Text in Outlook, instead of HTML, is shown as plain text. So are appointments and notes.
- It lists attachments by name and size, but doesn't keep them or search inside them.
- It has no login. To give people only their own mail, make each of them a key: `mails.createKey({ name: 'Ann', where: { people: 'ann@example.com' } })`.

Tried on 72 sample files from other open-source projects: 70 were read in under 40 ms each, and the other 2 were made to break programs like this one and got an error.

```bash
npm test    # makes its own Outlook files, among them 2,000 damaged ones
```
