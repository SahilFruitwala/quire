# quire: the command-line tool

Work with PDF files from a terminal, on the [Quire](https://github.com/SahilFruitwala/quire) engine.

## Install

Download it, unpack it and put `quire` somewhere on your `PATH`. Each file holds that one program and its licences; nothing else needs installing.

| System | Newest release |
|---|---|
| macOS 11 or later, Apple silicon | [`quire-cli-macos-arm64.tar.gz`](https://github.com/SahilFruitwala/quire/releases/latest/download/quire-cli-macos-arm64.tar.gz) |
| macOS 10.12 or later, Intel | [`quire-cli-macos-x86_64.tar.gz`](https://github.com/SahilFruitwala/quire/releases/latest/download/quire-cli-macos-x86_64.tar.gz) |
| Linux with glibc 2.28 or later, x86-64 | [`quire-cli-linux-x86_64.tar.gz`](https://github.com/SahilFruitwala/quire/releases/latest/download/quire-cli-linux-x86_64.tar.gz) |
| Linux with glibc 2.28 or later, arm64 | [`quire-cli-linux-arm64.tar.gz`](https://github.com/SahilFruitwala/quire/releases/latest/download/quire-cli-linux-arm64.tar.gz) |
| Windows, x86-64 | [`quire-cli-windows-x86_64.zip`](https://github.com/SahilFruitwala/quire/releases/latest/download/quire-cli-windows-x86_64.zip) |

For example, on a Mac with Apple silicon:

```sh
curl -fL https://github.com/SahilFruitwala/quire/releases/latest/download/quire-cli-macos-arm64.tar.gz | tar xz
sudo mkdir -p /usr/local/bin
sudo mv quire-cli-macos-arm64/quire /usr/local/bin/
quire --version
```

The programs aren't signed by Apple or Microsoft. macOS refuses to open one downloaded with a browser until you run `xattr -d com.apple.quarantine quire`; `curl` doesn't cause that. Windows may ask you to confirm the first run. Downloads are attached a few minutes after a release appears, so if a link is missing, take the file from the [release before](https://github.com/SahilFruitwala/quire/releases). Alpine and other systems without glibc need a build from source.

With Rust 1.99 or later you can build it instead:

```sh
cargo install --git https://github.com/SahilFruitwala/quire quire-cli
```

Or, from a checkout, `cargo build --release -p quire-cli` writes `target/release/quire`.

## Commands

`quire <command> --help` lists every option.

| Command | What it does |
|---|---|
| `info` | Page count and sizes, metadata, and what the file holds |
| `text` | Extract text as plain text, HTML or JSON |
| `search` | Find text and where it is on the page |
| `render` | Turn pages into PNG, JPEG or SVG images |
| `to-docx` | Convert to a Word document |
| `merge` | Join files, or chosen pages of them |
| `extract` | Keep only some pages, in the order given |
| `split` | Cut a file into several |
| `delete` | Remove pages |
| `rotate` | Turn pages |
| `compress` | Make a file smaller, losslessly unless asked otherwise |
| `encrypt`, `decrypt` | Add or remove password protection |
| `redact` | Remove text or areas from pages for good |
| `verify` | Check digital signatures |
| `fields`, `fill` | List and fill in form fields |
| `from-images` | Make a PDF from images |
| `repair` | Rewrite a damaged file |

```sh
quire text in.pdf --pages 2-last
quire render in.pdf -o page.png --dpi 200          # page-01.png, page-02.png, ...
quire merge cover.pdf report.pdf:1-3,7 -o out.pdf
quire split in.pdf -o part.pdf --every 10
quire compress scan.pdf -o small.pdf --max-size 2M
quire encrypt in.pdf -o locked.pdf --user-password-file pw.txt
quire --password-file pw.txt decrypt locked.pdf -o open.pdf
quire fill form.pdf -o filled.pdf --set name="Ada Lovelace" --set agree=yes
quire search in.pdf "Ada" --json
```

## Conventions

- Page numbers start at 1. Ranges look like `1-3,5,9-7`, and `last` is the last page.
- `-` reads stdin or writes stdout. Text and reports go to stdout unless you give `-o`; commands that write a PDF or image always need it, and it can't be one of the inputs.
- Warnings and notes go to stderr; `--quiet` hides them, except a warning that redacted text may remain.
- Prefer `--password-file` to `--password`: other users of the machine can see a command line.
- A saved file is not encrypted unless you use `encrypt`, even when the input was.

| Exit code | Meaning |
|---|---|
| 0 | Success |
| 1 | The answer is no: `search` or `redact --text` found nothing, a signature did not pass, or `--max-size` was not reached |
| 2 | Error |

## Redacting

```sh
quire redact in.pdf -o out.pdf --text "Ada Lovelace" --text "555-0100"
quire redact in.pdf -o out.pdf --area 1:72,90,200,104   # points from the top left, as `search` prints them
```

The text is removed from the file, not covered, and the result is searched again before it is written. Only page content is changed: when the text is also in the metadata, bookmarks, form fields or annotations you get a warning, and attachments and text inside images aren't searched. Always look at the result before you share it.

## Checking signatures

`quire verify` exits with 0 only when the file has a signature and every one is intact, with no later changes that are forbidden or that can't be accounted for. Whether you should trust the signer is a separate question: give the certificates you trust with `--roots`. Revocation isn't checked.

## Licence

Quire Attribution License (see [`LICENSE`](https://github.com/SahilFruitwala/quire/blob/master/LICENSE)).
