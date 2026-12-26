# I/O mbox [![Documentation](https://img.shields.io/docsrs/io-mbox?style=flat&logo=docs.rs&logoColor=white)](https://docs.rs/io-mbox/latest/io_mbox) [![Matrix](https://img.shields.io/badge/chat-%23pimalaya-blue?style=flat&logo=matrix&logoColor=white)](https://matrix.to/#/#pimalaya:matrix.org) [![Mastodon](https://img.shields.io/badge/news-%40pimalaya-blue?style=flat&logo=mastodon&logoColor=white)](https://fosstodon.org/@pimalaya) [![Sponsor](https://img.shields.io/badge/sponsor-pink?style=flat&logo=github-sponsors&logoColor=white)](https://pimalaya.org/sponsor/)

mbox client library for Rust

This library is composed of 2 layers, both no_std, and a filesystem module:

- Low-level **I/O-free** coroutines: `async fn` coroutines on [io-free](https://github.com/pimalaya/io-free), asking [io-fs](https://github.com/pimalaya/io-fs) and [io-time](https://github.com/pimalaya/io-time) requests, containing the whole mbox logic, usable anywhere
- High-level **commands** (`client` feature): `MboxRun` and `MboxRunAsync`, io-free's runners extended with every mbox operation, by path or by mailbox name, called on the application's `app!` catalogue
- The **lock host** (`std` feature): the filesystem module of that catalogue, [io-fs-std](https://github.com/pimalaya/io-fs-std)'s own with the dotlocks and fcntl locks beside it

## Table of contents

- [Features](#features)
- [Specification coverage](#specification-coverage)
- [Usage](#usage)
- [Examples](#examples)
- [Testing](#testing)
- [AI policy](https://github.com/pimalaya/.github/blob/master/AI_POLICY.md)
- [License](#license)
- [Social](#social)
- [Contributing](./CONTRIBUTING.md)
- [Sponsoring](#sponsoring)

## Features

- **I/O-free coroutines**: no_std state machines; no filesystem calls, no async runtime, run them from any blocking, async or fuzz harness.
- **Streaming**: files are read in chunks and scanned in bounded memory, whatever their size.
- **Every variant read**: mboxo, mboxrd, mboxcl and mboxcl2, LF or CRLF, with a strict `From_` line check that real-world archives pass.
- **Stable ids**: each message is addressed by a hash of its content, flag fields left out, so ids survive flag writes and rewrites by other clients.
- **Index**: a resumable scan index skips unchanged files and scans only what a delivery appended.
- **Full write support**: append, flag, remove, copy and move messages, create, delete, list and rename mailboxes.
- **Safe rewrites**: dotlock plus fcntl locking, and in-place tail rewrites that keep the file's inode, owner and mode.
- **Interoperable flags**: the c-client `Status`, `X-Status` and `X-Keywords` fields shared by mutt, Dovecot and UW-IMAP, with Thunderbird's fields read as a fallback.
- **Commands on any runtime**: blocking or async, the same commands run on the application's catalogue, its filesystem module the lock host.

> [!TIP]
> I/O mbox is written in [Rust](https://www.rust-lang.org/) and uses [cargo features](https://doc.rust-lang.org/cargo/reference/features.html) to gate the optional commands and lock host layers. The default feature set is declared in [Cargo.toml](./Cargo.toml) or on [docs.rs](https://docs.rs/crate/io-mbox/latest/features).

## Specification coverage

mbox is a family of de-facto formats rather than a standard. This library follows the variants described in [mbox(5)](https://manpages.debian.org/bookworm/mutt/mbox.5.en.html) and the [jdebp mbox family overview](https://web.archive.org/web/20160812091518/https://jdebp.eu./FGA/mail-mbox-formats.html), and the [Dovecot mbox conventions](https://doc.dovecot.org/admin_manual/mailbox_formats/mbox/) for flags, locking and the c-client pseudo message. It reads the four variants and writes mboxrd by default, locks with a dotlock then an fcntl lock (an open file description lock on Linux), and rewrites a file in place from the first changed message, through a temporary copy of the tail, as mutt does.

## Usage

An application declares its catalogue once with io-free's `app!`, io-mbox's lock host as its filesystem module and a time module, then calls the commands of `MboxRun` on it, lending the commands by name the `MboxSession` of its store:

```rust,ignore
use io_free::app;
use io_mbox::{
    client::{MboxRun, MboxSession},
    entry::append::MboxEntryAppendItem,
};

app! {
    fs: io_mbox::lock::host;
    time: io_time_std;
}

let mut app = App::new(&());
let session = MboxSession::new("/home/me/mail");

let item = MboxEntryAppendItem { contents: bytes, ..Default::default() };
let appended = app.mbox_entry_append_by_name(&session, "archive", vec![item])?;
let index = app.mbox_index_sync_by_name(&session, "archive", None)?.index;
```

A write asks the time module the wall clock (io-time's `TimeWall`) where it uses it. An async catalogue (`app_async!`) runs the same commands through `MboxRunAsync`, each a `Send` future.

See documentation at [docs.rs](https://docs.rs/io-mbox/latest/io_mbox).

## Examples

See complete examples at [./examples](./examples).

## Testing

Beside the unit and integration tests, a corpus suite runs format-agnostic invariants on every mbox it is given: agreement with mail-parser's mbox iterator, independence from the read size, flag and removal round trips that keep every other byte, append round trips in each format, and index resumption. It runs on the fixtures under tests/fixtures by default. tests/corpus/fetch.sh downloads pinned public archives (GNU Mailman, Apache, lore.kernel.org) for the ignored part of the suite, and any private mbox can be added through the `IO_MBOX_CORPUS_DIR` variable. Interoperability with formail and GNU mailutils, and a fuzz target of the scanner, complete the set.

## License

This project is licensed under either of:

- [MIT license](LICENSE-MIT)
- [Apache License, Version 2.0](LICENSE-APACHE)

## Social

- Chat on [Matrix](https://matrix.to/#/#pimalaya:matrix.org)
- News on [Mastodon](https://fosstodon.org/@pimalaya) or [RSS](https://fosstodon.org/@pimalaya.rss)
- Mail at [pimalaya.org@posteo.net](mailto:pimalaya.org@posteo.net)

## Sponsoring

[![nlnet](https://nlnet.nl/logo/banner-160x60.png)](https://nlnet.nl/)

Special thanks to the [NLnet foundation](https://nlnet.nl/) and the [European Commission](https://www.ngi.eu/) that have been financially supporting the project for years:

- 2022 → 2023: [NGI Assure](https://nlnet.nl/project/Himalaya/)
- 2023 → 2024: [NGI Zero Entrust](https://nlnet.nl/project/Pimalaya/)
- 2024 → 2026: [NGI Zero Core](https://nlnet.nl/project/Pimalaya-PIM/)
- 2026 → 2027: [NGI Zero Commons Fund](https://nlnet.nl/project/Pimalaya-pimdir/)

This program is part of Pimalaya, free software funded entirely by grants and donations. If you find it useful, consider [sponsoring](https://pimalaya.org/sponsor/) its development:

[![GitHub](https://img.shields.io/badge/-GitHub%20Sponsors-fafbfc?logo=GitHub%20Sponsors)](https://github.com/sponsors/soywod)
[![Ko-fi](https://img.shields.io/badge/-Ko--fi-ff5e5a?logo=Ko-fi&logoColor=ffffff)](https://ko-fi.com/pimalaya)
[![Buy Me a Coffee](https://img.shields.io/badge/-Buy%20Me%20a%20Coffee-ffdd00?logo=Buy%20Me%20A%20Coffee&logoColor=000000)](https://www.buymeacoffee.com/pimalaya)
[![Liberapay](https://img.shields.io/badge/-Liberapay-f6c915?logo=Liberapay&logoColor=222222)](https://liberapay.com/pimalaya)
[![thanks.dev](https://img.shields.io/badge/-thanks.dev-000000?logo=data:image/svg+xml;base64,PHN2ZyB3aWR0aD0iMjQuMDk3IiBoZWlnaHQ9IjE3LjU5NyIgY2xhc3M9InctMzYgbWwtMiBsZzpteC0wIHByaW50Om14LTAgcHJpbnQ6aW52ZXJ0IiB4bWxucz0iaHR0cDovL3d3dy53My5vcmcvMjAwMC9zdmciPjxwYXRoIGQ9Ik05Ljc4MyAxNy41OTdINy4zOThjLTEuMTY4IDAtMi4wOTItLjI5Ny0yLjc3My0uODktLjY4LS41OTMtMS4wMi0xLjQ2Mi0xLjAyLTIuNjA2di0xLjM0NmMwLTEuMDE4LS4yMjctMS43NS0uNjc4LTIuMTk1LS40NTItLjQ0Ni0xLjIzMi0uNjY5LTIuMzQtLjY2OUgwVjcuNzA1aC41ODdjMS4xMDggMCAxLjg4OC0uMjIyIDIuMzQtLjY2OC40NTEtLjQ0Ni42NzctMS4xNzcuNjc3LTIuMTk1VjMuNDk2YzAtMS4xNDQuMzQtMi4wMTMgMS4wMjEtMi42MDZDNS4zMDUuMjk3IDYuMjMgMCA3LjM5OCAwaDIuMzg1djEuOTg3aC0uOTg1Yy0uMzYxIDAtLjY4OC4wMjctLjk4LjA4MmExLjcxOSAxLjcxOSAwIDAgMC0uNzM2LjMwN2MtLjIwNS4xNTYtLjM1OC4zODQtLjQ2LjY4Mi0uMTAzLjI5OC0uMTU0LjY4Mi0uMTU0IDEuMTUxVjUuMjNjMCAuODY3LS4yNDkgMS41ODYtLjc0NSAyLjE1NS0uNDk3LjU2OS0xLjE1OCAxLjAwNC0xLjk4MyAxLjMwNXYuMjE3Yy44MjUuMyAxLjQ4Ni43MzYgMS45ODMgMS4zMDUuNDk2LjU3Ljc0NSAxLjI4Ny43NDUgMi4xNTR2MS4wMjFjMCAuNDcuMDUxLjg1NC4xNTMgMS4xNTIuMTAzLjI5OC4yNTYuNTI1LjQ2MS42ODIuMTkzLjE1Ny40MzcuMjYuNzMyLjMxMi4yOTUuMDUuNjIzLjA3Ni45ODQuMDc2aC45ODVabTE0LjMxNC03LjcwNmgtLjU4OGMtMS4xMDggMC0xLjg4OC4yMjMtMi4zNC42NjktLjQ1LjQ0NS0uNjc3IDEuMTc3LS42NzcgMi4xOTVWMTQuMWMwIDEuMTQ0LS4zNCAyLjAxMy0xLjAyIDIuNjA2LS42OC41OTMtMS42MDUuODktMi43NzQuODloLTIuMzg0di0xLjk4OGguOTg0Yy4zNjIgMCAuNjg4LS4wMjcuOTgtLjA4LjI5Mi0uMDU1LjUzOC0uMTU3LjczNy0uMzA4LjIwNC0uMTU3LjM1OC0uMzg0LjQ2LS42ODIuMTAzLS4yOTguMTU0LS42ODIuMTU0LTEuMTUydi0xLjAyYzAtLjg2OC4yNDgtMS41ODYuNzQ1LTIuMTU1LjQ5Ny0uNTcgMS4xNTgtMS4wMDQgMS45ODMtMS4zMDV2LS4yMTdjLS44MjUtLjMwMS0xLjQ4Ni0uNzM2LTEuOTgzLTEuMzA1LS40OTctLjU3LS43NDUtMS4yODgtLjc0NS0yLjE1NXYtMS4wMmMwLS40Ny0uMDUxLS44NTQtLjE1NC0xLjE1Mi0uMTAyLS4yOTgtLjI1Ni0uNTI2LS40Ni0uNjgyYTEuNzE5IDEuNzE5IDAgMCAwLS43MzctLjMwNyA1LjM5NSA1LjM5NSAwIDAgMC0uOTgtLjA4MmgtLjk4NFYwaDIuMzg0YzEuMTY5IDAgMi4wOTMuMjk3IDIuNzc0Ljg5LjY4LjU5MyAxLjAyIDEuNDYyIDEuMDIgMi42MDZ2MS4zNDZjMCAxLjAxOC4yMjYgMS43NS42NzggMi4xOTUuNDUxLjQ0NiAxLjIzMS42NjggMi4zNC42NjhoLjU4N3oiIGZpbGw9IiNmZmYiLz48L3N2Zz4=)](https://thanks.dev/u/gh/soywod)
[![PayPal](https://img.shields.io/badge/-PayPal-0079c1?logo=PayPal&logoColor=ffffff)](https://www.paypal.com/paypalme/soywod)
