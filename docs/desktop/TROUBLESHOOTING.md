# Desktop troubleshooting

depot has its own page, [depot/TROUBLESHOOTING.md](../depot/TROUBLESHOOTING.md).

| What you see | Why, and what to do |
|---|---|
| The run controls are off | The app found no usable `busfactory`: it looks next to itself, then on `PATH`, and refuses a file or directory others can write. A desktop launcher's `PATH` is shorter than your shell's, so start the app from a terminal |
| The designer lists no project workflows | The project is the directory the app was started in, and it needs a `.busfactory` folder |
| Resume is refused with a plan hash message | You started the app from another project than the one that started the run |
| Only a "Fixture" run is listed | Nothing has been recorded on this machine yet. The app reads `traces/` in busfactory's state directory |
| An extension is blocked | The app shows what a launch would refuse: signature, key scope, version range. `busfactory extensions list` and `busfactory doctor` say the same from the command line |
| A gate cannot be edited | On purpose. Edit the file by hand, or `busfactory workflow install <file> --allow gates` |
| Cancel is not offered | Only runs this app started can be cancelled from it |
| The first events after a quiet spell show a second late | An ended run that has been quiet for 2 s is polled once a second |
| Blank window on Linux in a VM or over remote X | Try `WEBKIT_DISABLE_COMPOSITING_MODE=1`. The containers also need software rendering and WebKit's sandbox off, which you should not do on a real desktop |
| macOS says the app is damaged | It is unsigned. See [INSTALL.md](INSTALL.md), after checking the checksum |
| Vitest loads fewer files than the folder holds | Build `shared-ui` first ([TESTING.md](TESTING.md)) |

When you report something, include the line the app prints on start (Tauri and webview versions) and
`busfactory version`.
