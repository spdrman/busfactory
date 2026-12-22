# Guided setup acceptance (#577)

This is the record for the guided setup flow of EPIC K: host list in, working pool out. I'm saying up front what it covers, because the issue asks for a real lab and I did not get one.

## What I ran

The whole flow, from the probe reports of three hosts (an amd64 manager, an amd64 worker and an arm64 worker that is also a benchmark host) to the client files, against a scripted lab shell. The shell answers the way Docker 29 answers on each command and remembers who joined, so the real code paths run: `setup::plan`, `setup::apply` with its state file, `PoolExecutor` mapping every step onto the bootstrap, trust, join, image and hook modules, and `connect::apply` writing both client files and running one throw-away job per node.

Run on the MacBook in a fenced build container (arm64, rust 1.100.0):

```
cargo test -p busfactory-devq --test executor_577
test a_step_it_does_not_know_and_a_host_it_was_not_given_are_refused_in_words ... ok
test a_failed_join_stops_there_without_the_join_token_and_a_second_apply_resumes ... ok
test every_image_is_built_where_the_plan_said_and_lands_in_the_coordinator_config_pinned_by_digest ... ok
test from_nothing_but_the_host_list_the_whole_plan_runs_each_step_on_its_own_host ... ok
test trust_pulls_the_pinned_image_only_when_one_exists_in_the_registry ... ok
test the_benchmark_hook_lands_on_the_benchmark_host_only_and_names_the_manager ... ok
test the_client_files_are_written_and_the_secrets_are_known_to_the_scrubber ... ok
test result: ok. 7 passed; 0 failed
```

What those tests show:

* the coordinator and registry start once, on the manager only, and a second apply after a failure skips them
* every host is given the registry CA, two hosts join, all three get the label
* each image is built on the host the plan chose, the arm64 build goes through the benchmark queue, and the coordinator config ends up with all four aliases pinned by digest
* the benchmark hook is installed on the benchmark host only and names the manager
* the client files are written, the private key and the token are on the scrubber's list, and a failed join reports without the join token

## What I did not run

* A real Swarm. No Docker-in-Docker lab and no spare hosts were used for this record, so nothing here proves Docker's answers match the scripted ones. The earlier devq lab scripts under `tools/devq-lab` cover the Swarm backend, but not this flow.
* amd64 and arm64 together on real hardware. The MacBook builds and tests are arm64 only, so an amd64 image build and an amd64 node were never touched.
* `ClientCheck` against a running coordinator. It maps `doctor`, the worker list and a throw-away job (reported by the host it ran on) onto the HTTP client, and it compiles, but no test drives it.
* The trust step's pull of a pinned image. With a fresh registry there is nothing pinned yet, so the executor leaves that pull out unless the caller gives a reference.

## Running it for real

Bring up two Docker-in-Docker nodes (one per architecture, or two real hosts), run `devq_setup_plan` with their probe reports, answer any questions, then `devq_setup_apply` and `devq_setup_verify`, and paste the transcript here. Until that is done #577 stays open.
