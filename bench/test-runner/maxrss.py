"""Run one command and report its peak RSS, so the test-runner benchmark can
publish memory beside wall time.

`getrusage(RUSAGE_CHILDREN).ru_maxrss` is the child's high-water mark — the same
measurement `bench/run.sh` falls back to when GNU time is absent. The marker
goes to stderr so the runner's stdout keeps its own shape; the harness strips it
before counting tests. Linux reports KiB and macOS bytes, so both are normalised
to KiB here. Python's own start-up is not part of the timed run: the harness
measures memory on the warm-up pass and wall time on the timed pass.
"""

import resource
import subprocess
import sys

proc = subprocess.run(sys.argv[1:])

kb = resource.getrusage(resource.RUSAGE_CHILDREN).ru_maxrss
if sys.platform == "darwin":
    kb //= 1024

print(f"MAXRSS_KB={kb}", file=sys.stderr)
sys.exit(proc.returncode)
