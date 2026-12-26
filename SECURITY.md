# Security

## Report a problem

Please don't put the details in a public issue.

- If the [Security tab](https://github.com/tasmith039/speir/security) has a **Report a vulnerability** button, use that. Only the maintainer sees it.
- If it doesn't, [open an issue](https://github.com/tasmith039/speir/issues/new) that only says you found a security problem, and you'll get a private way to send the rest.

Say which version it is, what somebody could do with it, and how to see it happen. One person maintains Speir, so there's no promised time for an answer.

## Which versions get fixes

The newest one. Speir is young, so there are no fixes for earlier versions.

## What counts

- A [limited API key](README.md#who-sees-what) that shows something about a hidden record, or can do more than it's allowed to.
- Getting in without the password or a key when `SPEIR_PASSWORD` is set.
- A request that reads or writes files outside the data folder, or runs code.
- A request from someone with a limited key that stops the server or loses records.

## What's known

- **Without `SPEIR_PASSWORD`, anyone who can reach the port can read and delete everything.** By default Speir listens only on the computer it runs on, but in the Docker image it listens on every address. So publish the port as `127.0.0.1:9200:9200`, or set a password.
- Speir has no HTTPS of its own. Put something in front of it that does, if passwords or keys cross a network you don't trust.
- Scores are worked out over all the records, so they can hint at how common a word is in the hidden ones. Elasticsearch does the same.
- Whoever has the password can do everything, also make a search that takes a lot of memory. Give the container a memory limit.
