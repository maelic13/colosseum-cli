"""Host-load measurement study, requests step 6 (the R2 part).

Python 3 on the standard library; Windows and Linux. It measures what the
CLI's host-load sampler can attribute, from outside the CLI:

  sample  every logical CPU's busy time, and the CPU time of the run's
          engine processes (the children of a running CLI) with the CPUs
          each may use, into a JSON-lines file;
  spin    a planted disturbance: a busy loop on given CPUs, continuous or
          in bursts;
  report  each CPU set the run's processes are confined to (a game slot),
          interval by interval: its busy share outside the run;
  nps     an engine's nodes per second on given CPUs, alone and with a
          spinner on other CPUs (an SMT sibling's cost).

  python tools/host_load_study.py sample run.jsonl --seconds 120 --parent PID
  python tools/host_load_study.py spin --cpus 6 --seconds 20
  python tools/host_load_study.py spin --cpus 8 --seconds 20 --duty-ms 50 --period-ms 500
  python tools/host_load_study.py report run.jsonl --window-ms 500 --cpus 3,5
  python tools/host_load_study.py nps ENGINE --cpus 2 --spin-cpus 3 --nodes 20000000

On Windows a CPU's busy time is the elapsed time-stamp-counter cycles less
its idle cycles (QueryIdleProcessorCycleTimeEx) and a process's is
QueryProcessCycleTime; both count at the TSC rate, which `report`
estimates from the idle CPUs. On Linux both are /proc ticks (USER_HZ).
"""

import argparse
import ctypes
import json
import os
import subprocess
import sys
import time

WINDOWS = sys.platform == "win32"

if WINDOWS:
    import ctypes.wintypes as wt

    k32 = ctypes.WinDLL("kernel32", use_last_error=True)
    k32.OpenProcess.restype = wt.HANDLE
    k32.GetCurrentProcess.restype = wt.HANDLE
    k32.CreateToolhelp32Snapshot.restype = wt.HANDLE
    _P = ctypes.c_void_p
    k32.QueryProcessCycleTime.argtypes = [wt.HANDLE, _P]
    k32.GetProcessAffinityMask.argtypes = [wt.HANDLE, _P, _P]
    k32.SetProcessAffinityMask.argtypes = [wt.HANDLE, ctypes.c_size_t]

    class _ProcessEntry(ctypes.Structure):
        _fields_ = [
            ("dwSize", wt.DWORD),
            ("cntUsage", wt.DWORD),
            ("th32ProcessID", wt.DWORD),
            ("th32DefaultHeapID", ctypes.c_size_t),
            ("th32ModuleID", wt.DWORD),
            ("cntThreads", wt.DWORD),
            ("th32ParentProcessID", wt.DWORD),
            ("pcPriClassBase", ctypes.c_long),
            ("dwFlags", wt.DWORD),
            ("szExeFile", ctypes.c_wchar * 260),
        ]


def _mask_cpus(mask):
    return [c for c in range(mask.bit_length()) if mask >> c & 1]


def _cpus_mask(cpus):
    return sum(1 << c for c in cpus)


def _parse_cpus(text):
    out = []
    for part in text.split(","):
        lo, _, hi = part.partition("-")
        out.extend(range(int(lo), int(hi or lo) + 1))
    return out


class WindowsReader:
    """Group 0 only; this study's hosts have at most 64 logical CPUs."""

    def __init__(self):
        self.cpus = k32.GetActiveProcessorCount(0)
        self.handles = {}

    def cpu_counters(self):
        values = (ctypes.c_ulonglong * self.cpus)()
        size = ctypes.c_ulong(ctypes.sizeof(values))
        if not k32.QueryIdleProcessorCycleTimeEx(ctypes.c_ushort(0), ctypes.byref(size), ctypes.byref(values)):
            raise OSError(ctypes.get_last_error())
        return {"idle_cycles": list(values)}

    def children(self, parent):
        snap = k32.CreateToolhelp32Snapshot(2, 0)
        entry = _ProcessEntry()
        entry.dwSize = ctypes.sizeof(_ProcessEntry)
        found = []
        more = k32.Process32FirstW(snap, ctypes.byref(entry))
        while more:
            if entry.th32ParentProcessID == parent and entry.szExeFile.lower() != "conhost.exe":
                found.append((entry.th32ProcessID, entry.szExeFile))
            more = k32.Process32NextW(snap, ctypes.byref(entry))
        k32.CloseHandle(snap)
        return found

    def process(self, pid, name):
        # The handle is held for the whole sample so that an exited
        # process's last figures stay readable.
        if pid not in self.handles:
            handle = k32.OpenProcess(0x1000, False, pid)
            if not handle:
                return None
            self.handles[pid] = handle
        handle = self.handles[pid]
        cycles = ctypes.c_ulonglong()
        k32.QueryProcessCycleTime(handle, ctypes.byref(cycles))
        process_mask, system_mask = ctypes.c_size_t(), ctypes.c_size_t()
        k32.GetProcessAffinityMask(handle, ctypes.byref(process_mask), ctypes.byref(system_mask))
        return [pid, name, _mask_cpus(process_mask.value), cycles.value]


class LinuxReader:
    def __init__(self):
        self.cpus = os.cpu_count()
        self.names = {}

    def cpu_counters(self):
        busy, total = [], []
        for line in open("/proc/stat"):
            if line.startswith("cpu") and line[3].isdigit():
                v = [int(x) for x in line.split()[1:9]]  # guest time is inside user
                total.append(sum(v))
                busy.append(sum(v) - v[3] - v[4])  # less idle and iowait
        return {"busy_ticks": busy, "total_ticks": total}

    @staticmethod
    def _stat(pid):
        text = open(f"/proc/{pid}/stat").read()
        return text[text.index("(") + 1 : text.rindex(")")], text[text.rindex(")") + 2 :].split()

    def children(self, parent):
        found = []
        for entry in os.listdir("/proc"):
            if entry.isdigit():
                try:
                    name, fields = self._stat(entry)
                except OSError:
                    continue
                if int(fields[1]) == parent:
                    found.append((int(entry), name))
        return found

    def process(self, pid, name):
        try:
            _, fields = self._stat(pid)
            cpus = sorted(os.sched_getaffinity(pid))
        except OSError:
            return None  # reaped: its last interval is lost
        return [pid, name, cpus, int(fields[11]) + int(fields[12])]


def reader():
    return WindowsReader() if WINDOWS else LinuxReader()


def command_sample(args):
    source = reader()
    known = {}
    deadline = time.perf_counter() + args.seconds
    tick = time.perf_counter()
    with open(args.out, "w") as out:
        while time.perf_counter() < deadline:
            record = {"wall": time.time(), "ns": time.perf_counter_ns(), "platform": sys.platform}
            record.update(source.cpu_counters())
            processes = []
            if args.parent is not None:
                for pid, name in source.children(args.parent):
                    known.setdefault(pid, name)
                for pid, name in list(known.items()) + [(args.parent, "<harness>")]:
                    figures = source.process(pid, name)
                    if figures is not None:
                        processes.append(figures)
            record["processes"] = processes
            out.write(json.dumps(record) + "\n")
            tick += args.interval_ms / 1000
            time.sleep(max(0.0, tick - time.perf_counter()))


def _pin_self(cpus):
    if WINDOWS:
        if not k32.SetProcessAffinityMask(k32.GetCurrentProcess(), _cpus_mask(cpus)):
            raise OSError(ctypes.get_last_error())
    else:
        os.sched_setaffinity(0, cpus)


def command_spin(args):
    if args.cpus:
        _pin_self(_parse_cpus(args.cpus))
    started = time.time()
    deadline = time.perf_counter() + args.seconds
    while time.perf_counter() < deadline:
        if args.duty_ms is None:
            continue
        burst = time.perf_counter()
        while time.perf_counter() - burst < args.duty_ms / 1000:
            pass
        time.sleep(max(0.0, (args.period_ms - args.duty_ms) / 1000))
    print(json.dumps({"cpus": args.cpus, "started": started, "ended": time.time(), "duty_ms": args.duty_ms, "period_ms": args.period_ms}))


def _quantile(values, q):
    ordered = sorted(values)
    return ordered[min(len(ordered) - 1, round(q * (len(ordered) - 1)))]


def _busy_seconds(a, b, rate):
    """Each CPU's busy seconds between two records, and the elapsed seconds."""
    elapsed = (b["ns"] - a["ns"]) / 1e9
    if "idle_cycles" in a:
        busy = [elapsed - (y - x) / rate for x, y in zip(a["idle_cycles"], b["idle_cycles"])]
    else:
        hz = os.sysconf("SC_CLK_TCK")
        busy = [(y - x) / hz for x, y in zip(a["busy_ticks"], b["busy_ticks"])]
    return busy, elapsed


def _process_seconds(units, record, rate):
    return units / rate if "idle_cycles" in record else units / os.sysconf("SC_CLK_TCK")


def command_report(args):
    records = [json.loads(line) for line in open(args.sample)]
    rate = None
    if "idle_cycles" in records[0]:
        # The idle-cycle counter runs at the TSC rate: the fastest CPUs to
        # accumulate idle cycles are the idle ones.
        rates = []
        for a, b in zip(records, records[1:]):
            elapsed = (b["ns"] - a["ns"]) / 1e9
            rates.extend((y - x) / elapsed for x, y in zip(a["idle_cycles"], b["idle_cycles"]))
        rate = _quantile(rates, 0.9)
        print(f"TSC rate estimated from idle CPUs: {rate / 1e9:.4f} GHz")
    groups = sorted({tuple(p[2]) for r in records for p in r["processes"] if p[1] != "<harness>"})
    print("slots (CPU sets of the run's processes):", [list(g) for g in groups])
    watch = _parse_cpus(args.cpus) if args.cpus else []
    t0 = records[0]["wall"]
    step = max(1, round(args.window_ms / ((records[-1]["ns"] - records[0]["ns"]) / 1e6 / (len(records) - 1))))
    quiet = []
    harness = []
    for i in range(0, len(records) - step, step):
        a, b = records[i], records[i + step]
        busy, elapsed = _busy_seconds(a, b, rate)
        before = {p[0]: p for p in a["processes"]}
        run = {g: 0.0 for g in groups}
        for p in b["processes"]:
            delta = p[3] - (before[p[0]][3] if p[0] in before else 0)
            seconds = _process_seconds(delta, b, rate)
            if p[1] == "<harness>":
                if p[0] in before:
                    harness.append(seconds / elapsed)
            elif tuple(p[2]) in run:
                run[tuple(p[2])] += seconds
        at = a["wall"] - t0
        line = f"{at:7.1f}s"
        for g in groups:
            share = (sum(busy[c] for c in g) - run[g]) / (len(g) * elapsed)
            line += f" | {max(0.0, share) * 100:5.1f}%"
            if args.quiet_before is not None and args.quiet_after <= a["wall"] - t0 and b["wall"] - t0 <= args.quiet_before:
                quiet.append(share)
        if watch:
            line += " | " + " ".join(f"{c}:{busy[c] / elapsed * 100:3.0f}%" for c in watch)
        print(line)
    if quiet:
        print(
            f"quiet from {args.quiet_after:.0f} s to {args.quiet_before:.0f} s at {step * 100} ms: median {_quantile(quiet, 0.5) * 100:.2f}%, "
            f"p95 {_quantile(quiet, 0.95) * 100:.2f}%, p99 {_quantile(quiet, 0.99) * 100:.2f}%, max {max(quiet) * 100:.2f}%"
        )
    if harness:
        print(f"harness process: {sum(harness) / len(harness) * 100:.2f}% of one CPU on average")


def _engine_nps(engine, cpus, threads, nodes):
    process = subprocess.Popen([engine], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, bufsize=1)
    if WINDOWS:
        k32.SetProcessAffinityMask(int(process._handle), _cpus_mask(cpus))
    else:
        os.sched_setaffinity(process.pid, cpus)

    def send(text):
        process.stdin.write(text + "\n")
        process.stdin.flush()

    def until(prefix):
        lines = []
        while True:
            lines.append(process.stdout.readline())
            if lines[-1].startswith(prefix):
                return lines

    send("uci")
    until("uciok")
    send(f"setoption name Threads value {threads}")
    send("setoption name Hash value 64")
    send("ucinewgame")
    send("position startpos moves e2e4 e7e5 g1f3 b8c6 f1b5")
    send("isready")
    until("readyok")
    started = time.perf_counter()
    send(f"go nodes {nodes}")
    lines = until("bestmove")
    elapsed = time.perf_counter() - started
    send("quit")
    process.wait()
    searched = [int(line.split(" nodes ")[1].split()[0]) for line in lines if " nodes " in line][-1]
    return searched / elapsed


def command_nps(args):
    cpus = _parse_cpus(args.cpus)
    threads = args.threads or len(cpus)
    for label in ("alone", "with spinner", "alone"):
        spinner = None
        if label == "with spinner":
            spinner = subprocess.Popen([sys.executable, __file__, "spin", "--cpus", args.spin_cpus, "--seconds", "3600"], stdout=subprocess.DEVNULL)
            time.sleep(0.5)
        try:
            rates = [_engine_nps(args.engine, cpus, threads, args.nodes) for _ in range(args.repetitions)]
        finally:
            if spinner:
                spinner.kill()
        print(f"{label:12s}: {' '.join(f'{r / 1e6:.2f}' for r in rates)} Mnps, mean {sum(rates) / len(rates) / 1e6:.2f}")


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(dest="command", required=True)
    sample = commands.add_parser("sample")
    sample.add_argument("out")
    sample.add_argument("--seconds", type=float, required=True)
    sample.add_argument("--interval-ms", type=int, default=100)
    sample.add_argument("--parent", type=int)
    spin = commands.add_parser("spin")
    spin.add_argument("--cpus")
    spin.add_argument("--seconds", type=float, required=True)
    spin.add_argument("--duty-ms", type=float)
    spin.add_argument("--period-ms", type=float)
    report = commands.add_parser("report")
    report.add_argument("sample")
    report.add_argument("--window-ms", type=int, default=500)
    report.add_argument("--cpus", help="also print these CPUs' busy share")
    report.add_argument("--quiet-before", type=float, help="summarise the intervals before this second")
    report.add_argument("--quiet-after", type=float, default=0.0, help="and from this second")
    nps = commands.add_parser("nps")
    nps.add_argument("engine")
    nps.add_argument("--cpus", required=True)
    nps.add_argument("--spin-cpus", required=True)
    nps.add_argument("--threads", type=int)
    nps.add_argument("--nodes", type=int, default=20_000_000)
    nps.add_argument("--repetitions", type=int, default=3)
    args = parser.parse_args()
    {"sample": command_sample, "spin": command_spin, "report": command_report, "nps": command_nps}[args.command](args)


if __name__ == "__main__":
    main()
