# RY-18: onboarding script

Each person runs this alone, with the clock noted at each step in the onboarding rows of [measurement-sheet.csv](measurement-sheet.csv) (minutes since start, and "help" if they had to ask). The total of the minutes to step 6 is M01, the number of "help" marks is M02, reaching step 6 within 7 days is M03.

The command names below are the ones listed in [depot-map.csv](../ry-13/depot-map.csv) and the routing note in the RY-13 README. I did not run this script, and the script is PROPOSED until a rehearsal on a fixture repository (day -14 to -1) has been timed and any wrong line fixed.

| Step | What the person does | Done when |
|---|---|---|
| 1 | Read the one-page note: what it does, what stays the same, how to bypass, how to undo | they can say how to bypass and how to undo |
| 2 | Install the build the keeper hands out (pinned version, checksum shown) | the version prints |
| 3 | Run `rigyard doctor` and read what it says | doctor reports no problem, or the keeper has the report |
| 4 | Submit a trivial command with `rigyard run`, follow it with `rigyard status` and `rigyard logs` | the output and the exit code match running it directly |
| 5 | Submit a command, then `rigyard cancel` it | status shows it cancelled |
| 6 | Run `rigyard route install --shim-dir DIR`, then run their usual test command in a fixture repository | the command ran through Rigyard (`rigyard list` shows the job with a receipt) |
| 7 | Run the same command once with `RIGYARD_BYPASS=1` | it ran directly and `rigyard list` shows nothing new |
| 8 | Run `rigyard route status` and note what it prints | they know where to look later |
| 9 | Say, to the keeper, how to undo it. Do not run `route uninstall` | they name the command |

Step 6 is the end of M01. Steps 7 to 9 are not timed against the person.

## Not in the script

Real Claude Code and Codex sessions are a separate follow-up (RY-13 proves scripted sessions only), so the script does not ask anybody to prove that. Nobody is asked to change a model account or add a key.
