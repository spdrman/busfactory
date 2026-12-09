# Installing the desktop preview

The desktop app is an unsigned preview for macOS and Linux. Nothing is signed or notarised and there
is no updater, so you check what you downloaded yourself, and you upgrade by installing the next one.
It follows the runs busfactory recorded on your machine (it opens on a labelled replay of a recorded
Claude Code run), lists your installed extensions and workflows, can start, resume, approve and
cancel runs, edits and saves workflow files, and reveals or opens the files a run produced. It asks
for no login.

**Install the `busfactory` command too.** The packages don't contain it. The app starts runs with the
`busfactory` that sits next to it, or else the first one on its `PATH`, and a desktop launcher's
`PATH` is often shorter than your shell's. Without it the run controls are off and say why. The
project is the directory the app was started in.

## Check the download first

Every package file name ends in `_unsigned-preview`. Every package build writes `SHA256SUMS` and `provenance.json` (source commit and tree, toolchain
versions, lockfile hashes) next to the packages. Get all of them from the same place, then:

```sh
sha256sum -c --ignore-missing SHA256SUMS      # macOS: shasum -a 256 -c --ignore-missing SHA256SUMS
```

A checksum that matches says the file is the one that was listed. It does not say who listed it,
because nothing is signed. If you want more than that, build it from source (below).

## Linux: the .deb

For Ubuntu 22.04 or newer and Debian 12 or newer. apt pulls in WebKitGTK 4.1 and GTK 3 from your
distribution.

```sh
sudo apt install ./busfactory\ Desktop_*.deb
busfactory-desktop
sudo apt remove busfactory-desktop
```

The licence and the third party notices land in `/usr/share/doc/busfactory-desktop/`.

## Linux: the AppImage

Not published, for the licence reason in [SECURITY-317.md](SECURITY-317.md) (it carries copies of
system libraries). If you build your own:

```sh
chmod +x ./busfactory*.AppImage
./busfactory*.AppImage                         # without FUSE: APPIMAGE_EXTRACT_AND_RUN=1 ./busfactory*.AppImage
```

It still expects the desktop's own graphics and sound libraries (OpenGL, EGL, GLES, ALSA). Delete the
file to remove it.

## macOS

These steps have not been tried on a Mac yet (see [SECURITY-317.md](SECURITY-317.md)).

Open the `.dmg` (or unpack the `.app.tar.gz`) and drag **busfactory Desktop** to Applications. Gatekeeper
refuses an unsigned app that came from the network. After checking the checksum, do one of these:

- open it once, dismiss the warning, then **System Settings > Privacy & Security > Open Anyway**, or
- if macOS only says the app is damaged, remove the quarantine mark from this one app:
  `xattr -dr com.apple.quarantine "/Applications/busfactory Desktop.app"`

Don't turn Gatekeeper off for the whole machine. To remove the app, drag it to the Bin.

### macOS with Homebrew

Each release has a formula that installs the CLI and the desktop app together (Apple silicon only). Use the one on
the release, after checking its checksum like any other download:

```sh
brew install --formula https://github.com/spdrman/busfactory/releases/download/vX.Y.Z/busfactory-gui.rb
```

or, from the tap that is this repository, `brew tap spdrman/busfactory https://github.com/spdrman/busfactory && brew install
spdrman/busfactory/busfactory-gui`. It conflicts with the plain `busfactory` formula, since both install `bin/busfactory`.

Start the app with `busfactory-gui`. It does what I used to do by hand: in the current directory when that has a `.busfactory`
directory, otherwise in `~/.local/share/busfactory/gui` (set `BUSFACTORY_GUI_DIR` to use another), it runs `mkdir -p .busfactory`,
puts Homebrew's bin directory first on `PATH` so the provider CLIs are found, and starts `busfactory-desktop`. The app is still
unsigned, so the Gatekeeper steps above apply (`xattr -dr com.apple.quarantine "$(which busfactory-desktop)"`).

## Building from source

Linux, in a container (the packages come out for the container's architecture):

```sh
docker build -f desktop/Dockerfile.linux -t busfactory-desktop-linux desktop
docker run --rm -v "$PWD":/src -w /src -e APPIMAGE_EXTRACT_AND_RUN=1 busfactory-desktop-linux \
  sh -c 'git config --global safe.directory /src && sh tools/desktop/package.sh deb,appimage out'
docker run --rm -v "$PWD":/src -w /src ubuntu:24.04 sh tools/desktop/install-test.sh deb out
```

A git worktree's `.git` points outside the mounted folder, so use a full clone, or pass
`SOURCE_COMMIT` and `SOURCE_TREE` with `-e`.

macOS needs a native toolchain, the same one as [VERIFY-MACOS.md](VERIFY-MACOS.md):

```sh
sh tools/desktop/package.sh app,dmg out
```

## The provider CLIs

No provider CLI, key or token ships with busfactory or with the desktop app, and neither installs one
for you. Install the ones you want from their vendors, following the vendor's own instructions and
terms, and sign in with the vendor's own command. busfactory never reads a vendor's login or token
files.

- The programs an extension may start are `claude`, `codex`, `gemini` and `kimi`. You can add more
  names yourself in `extra_official_clis` in `<config>/extension-policy.toml`; an extension can't.
- A program is only used when it sits in an absolute directory that others can't write to.
- `busfactory doctor` checks your setup, and `busfactory extensions list` shows what is installed.
- Providers busfactory calls itself are set up as [PROVIDERS.md](../PROVIDERS.md) describes.
