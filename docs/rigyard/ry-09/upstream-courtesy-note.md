# Courtesy note for the Offrig maintainers (not sent)

I wrote this for myself to send if I want to. Nothing in Rigyard waits for it, and nobody has opened an issue, a pull request or a comment upstream.

Hi, I drive `offrig run` from a scheduler and I like how little it asks of the rig. This is what I ran into when the client dies, and what would let me stop keeping my own bookkeeping. All of it is at v0.11.3 (`37fc3e412b4085fe1c1d673aaec9d5f329b06637`).

## What I see

- A run lives and dies with one client connection. If the client is killed, the remote command is killed (`runner.rs` around lines 2283 to 2289, and `ipc.rs` around lines 139 to 175 for the frames a client can send). That is a sensible rule, but from the outside I cannot tell "never started", "ran and finished" and "still running" apart when the client is gone.
- There is no id for a run that I can look up later, no way to ask for the status of one, and no way to stop one by id.
- A daemon run outlives the client, and I could not find what it does to a run when the client dies. I only use `--no-daemon` for that reason.
- Exit codes 124 to 127 overlap with the exit codes of the remote command, so I read the `error` field of the JSON stream, and a run that ends without a terminal event is "unknown" for me.

## What I would ask, in the order it would help me

1. **A run id** printed in the first event of the stream and written into the report file, stable for the life of the sandbox. This alone lets me record "what I started" before the connection can drop.
2. **Status by id**: `offrig run status <id>` answering running, finished (with the exit code and the report) or not found. This turns "unknown" into a fact without a probe of the process table.
3. **Kill by id**: a stop that does not depend on the client being alive, with an answer that says whether the command ended.
4. **Reattach by id** to a run whose client died, or at least a documented guarantee that a dead client always ends the remote command, including when the SSH transport drops silently and not only when the client closes cleanly.
5. A sentence in the docs about what a daemon does to a run when its client dies.

## What I do meanwhile

I keep my own attempt table, start the client from a small wrapper that owns its process group and writes a heartbeat, put the attempt id into the command's environment as a marker, and treat any run I cannot prove ended as unknown: its capacity stays reserved and the job is never run again on its own. Paths I cannot make safe that way are refused before launch by name (`rejected-paths.csv`). Each of those rows lists which of the three changes above would let me open it.

Thanks for the project.
