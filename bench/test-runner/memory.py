"""Run one command and report what it cost in memory, so the test-runner
benchmark can publish memory beside wall time.

Run inside a cgroup of its own (`systemd-run --user --scope`), it reports two
figures on stderr, in KiB:

- `TREE_KB`: the cgroup's `memory.peak` less what this wrapper held before it
  started the command, i.e. the high-water mark of the whole process tree the
  command started — every worker and per-file process included, shared pages
  counted once. Page cache charged to an earlier cgroup (the runtime's own
  binary, read by the warm-up run) is not counted here; pages the run itself
  brings in are.
- `MAXRSS_KB`: `getrusage(RUSAGE_CHILDREN).ru_maxrss`, the largest single
  process — the measure bench/run.sh uses. Shared pages are counted in full.

Outside a cgroup v2 hierarchy with `memory.peak`, only `MAXRSS_KB` is
reported. Linux reports ru_maxrss in KiB and macOS in bytes; both are
normalised to KiB.
"""

import resource
import subprocess
import sys


def cgroup_dir():
    try:
        with open("/proc/self/cgroup") as f:
            for line in f:
                hierarchy, _, path = line.rstrip("\n").split(":", 2)
                if hierarchy == "0":
                    return "/sys/fs/cgroup" + path
    except OSError:
        pass
    return None


def read_int(path):
    try:
        with open(path) as f:
            return int(f.read().strip())
    except (OSError, ValueError):
        return None


cg = cgroup_dir()
before = read_int(cg + "/memory.current") if cg else None

proc = subprocess.run(sys.argv[1:])

peak = read_int(cg + "/memory.peak") if cg else None
if peak is not None and before is not None:
    print(f"TREE_KB={max(0, peak - before) // 1024}", file=sys.stderr)

kb = resource.getrusage(resource.RUSAGE_CHILDREN).ru_maxrss
if sys.platform == "darwin":
    kb //= 1024
print(f"MAXRSS_KB={kb}", file=sys.stderr)
sys.exit(proc.returncode)
