# Contributing

Thanks for helping. The most useful thing you can send is a request that Elasticsearch answers differently.

## Report a wrong answer

[Open an issue](https://github.com/tasmith039/speir/issues/new/choose) with the mapping, a record or two, the request, and both answers. First see if it's a [known difference](README.md#where-it-differs-from-elasticsearch). If Speir says that it doesn't support something, tell us what your app needs it for.

If it's about security, such as an API key that shows a record it shouldn't, follow [SECURITY.md](SECURITY.md) instead.

## Before you write code

For a fix, go ahead. For a feature, open an issue first, so you don't spend time on something that [stays out](ROADMAP.md#what-stays-out).

## Make the change

You need Rust 1.88 or newer and Python 3.12 or newer. For the Node.js library, also Node.js 22 or newer.

```bash
cargo test && cargo build --release
python3 tests/compat.py
```

[AGENTS.md](AGENTS.md) says where things are, which other tests to run for which change, and what must not break. It's written for AI agents, but it's just as true for people. The rule above all others: **the same answer as Elasticsearch, or an error that says what's missing.**

- Add a test that fails without your change.
- Don't run `cargo fmt`. The code isn't formatted with it, and your change would get lost among thousands of others.
- One change per pull request.
- If Speir behaves differently after it, change the README too.

If you can't run a real Elasticsearch to record an answer, say so in the pull request. We can do it.

## Using AI

Claude Code [wrote most of Speir](README.md#built-with-ai), so AI is welcome here. What counts is whether the answers are right.

- **Say that you used it**, and which one, in the pull request.
- **It's your pull request.** Read it before you send it, and be able to say what it does and why.
- **Show that it works.** Say which tests you ran and what came out. Never edit an expected answer to make a test pass.
- **Check what it says about Elasticsearch** with a real one. AI is often sure and wrong about the details.
- **For an issue, run the request yourself.** Don't send problems that an AI only suspects.

Issues and pull requests that nobody checked may be closed without a long answer.

## License

What you send is under the [MIT license](LICENSE), like the rest. Don't send code copied or translated from Elasticsearch after version 7.10, whose licenses don't allow that. If you follow another project's code, add it to [NOTICE](NOTICE).
