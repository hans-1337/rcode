# rcode

A code editor for all languages, written in Rust. No AI, no telemetry, no browser inside: it starts at
once and needs about 35 MB of memory.

![A project in rcode with a problem found by the compiler](docs/rcode.png)

- **Colors for about 200 languages**, and tools for 75 of them: comments, indentation, building, running
- **F5 runs, F7 builds.** It knows Cargo, Go, CMake, Make, Meson, npm, Gradle, Maven, Zig and more, or
  starts the compiler for a single file. Problems are shown in the text, and `F8` goes to the next one.
- **Terminals** inside
- **Go to anything** with `Ctrl+P`: files, `>` commands, `@` functions, `:` lines
- **Several cursors**, search and replace in all files, words that complete themselves
- **Git**: changed lines and files have a color
- **Extensions** for languages, colors, commands and filters, without programming
- Files, tabs and cursors are there again the next time. English and Czech.

It doesn't have language servers yet, so it can't rename a variable everywhere or show types. Split
views, folding and wrapping long lines are missing as well.

## Install

On an up-to-date Arch Linux with `libxkbcommon`, there is nothing to build:

```bash
curl -LO https://github.com/hans-1337/rcode/releases/latest/download/rcode-x86_64.tar.gz
curl -LO https://github.com/hans-1337/rcode/releases/latest/download/SHA256SUMS
sha256sum -c SHA256SUMS && tar -xzf rcode-x86_64.tar.gz
./rcode-x86_64/install.sh
```

To build it yourself, you need [Rust](https://rustup.rs) and `libxkbcommon`. The compilers of your languages aren't included:

```bash
git clone https://github.com/hans-1337/rcode
cd rcode
./install.sh
```

`PREFIX=~/.local ./install.sh` installs it only for you, and `./install.sh --uninstall` removes it.

## Shortcuts

| Keys | What they do |
| --- | --- |
| Ctrl+P | Go to a file |
| Ctrl+Shift+P | All commands |
| Ctrl+R, Ctrl+G | Go to a function, to a line |
| F12, Alt+Left | Go to where it is made, and back |
| Ctrl+F, Ctrl+H, Ctrl+Shift+F | Find, replace, find in all files |
| Ctrl+D | Also select the next same word |
| Ctrl+Alt+Up, Ctrl+Alt+Down | One more cursor |
| Alt+Up, Alt+Down | Move the line |
| Ctrl+/ | Comment on or off |
| F5, F7, Ctrl+F7 | Run, build, test |
| F8 | Next problem |
| Ctrl+` | To the terminal and back |
| Ctrl+Shift+E, Ctrl+B | Files, left side on or off |
| Ctrl+comma | Settings, where all of these can be changed |

## Add a language

Open the extensions with `Ctrl+Shift+X`, choose **Add a language**, and write its name, the endings of its
files and its keywords. That makes a file like this one, where more can be set:

```toml
name = "Brain"
version = "1.0"

[[language]]
name = "Brain"
files = ["bf"]
comment = "#"
keywords = ["loop", "end"]
run = "brain {file}"
```

Such a folder can also have syntaxes for Sublime Text (`.sublime-syntax`), color themes (`.tmTheme`),
commands with shortcuts, and filters that change the selected text. **Make an extension** shows an
[example of everything](src/example-extension.toml). To share one, upload the folder to any git
server; others add it with **Install from an address**. Extensions can run commands, so only install those
you trust.

If your language should be known to everybody, add it to [`languages.toml`](src/languages.toml).

GPL-3.0-only
