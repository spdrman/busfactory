# What rung 1 needs from the depot

Rung 1 is the real two-ended run: the Offrig client in one passenger and the far end of an `ssh` rig next to it. No spare machine is involved and nobody has to approve one. The depot cannot host it today, from a probe I ran (job 01a2c06d-aac7-71d3-bb02-a7750c2b3ff7, STAGE capability_probe):

- the passenger runs as uid 10001 with no Docker or Podman socket, so there is nothing for the `ssh` provider to inject `offrigd` into (busfactory #882);
- user namespaces are refused (`unshare -U`), so a rootless engine inside the passenger is out too;
- the cgroup tree is read-only, so no memory guard or resource limit can be set up inside it;
- a passenger has no peer to connect to (#879), and only approved images run (#874).

The `ssh` client is present in the passenger. When those gaps close, the scripts here run unchanged: `scripts/setup-rig.sh` adds the rig, `scripts/run-all.sh` runs every case, `scripts/scrub.sh` makes the copy to attach and `scripts/rollback.sh` removes the rig and sandboxes. The SSH key is made inside the fixture and dies with it, and nothing goes through `--env` or the command line. The disconnect cases use these hooks, which a fixture sets to commands that act only on its own far end: `RY03_HOOK_STOP_CONTAINER`, `RY03_HOOK_DROP_NET`, `RY03_HOOK_RESTORE`, `RY03_HOOK_REMOTE_PS`, plus `RY03_HOST`, `RY03_ALLOWED_PEERS` and `RY03_SCRUB_WORDS`.

## Not done, on purpose

No timed measurement and no benchmark: the 90 second sleep and the 256 MiB payload only open a window for the disconnect.
