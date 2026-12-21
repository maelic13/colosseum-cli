"""Measure whether Windows counts a thread's cycles at one constant rate.

Usage: python tools/cycle_rate.py [--milliseconds 100] [--rounds 3]

A process's cycles give its CPU time only if their rate is known and is the same
on every CPU and at every clock speed. This pins itself to each CPU in turn,
keeps it busy, and divides the cycles of the process and of the thread by the
wall time. Interrupted rounds read low, so each CPU's highest round counts.
Run it on a quiet host, on mains and on battery.
"""

import argparse
import ctypes
import sys
import time


def measure(kernel32, milliseconds):
    """Process and thread cycles for one busy stretch, in MHz of wall time."""
    process, thread = kernel32.GetCurrentProcess(), kernel32.GetCurrentThread()
    counts = [ctypes.c_uint64() for _ in range(4)]

    def read(at):
        if not kernel32.QueryProcessCycleTime(process, ctypes.byref(counts[at])):
            raise ctypes.WinError(ctypes.get_last_error())
        if not kernel32.QueryThreadCycleTime(thread, ctypes.byref(counts[at + 1])):
            raise ctypes.WinError(ctypes.get_last_error())

    read(0)
    start = time.perf_counter_ns()
    end = start + milliseconds * 1_000_000
    while time.perf_counter_ns() < end:
        pass
    read(2)
    wall = time.perf_counter_ns() - start
    return tuple((counts[at + 2].value - counts[at].value) * 1000 / wall for at in (0, 1))


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--milliseconds", type=int, default=100)
    parser.add_argument("--rounds", type=int, default=3)
    arguments = parser.parse_args()
    if sys.platform != "win32":
        sys.exit("this measures a Windows counter")
    kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
    for name in ("GetCurrentProcess", "GetCurrentThread"):
        getattr(kernel32, name).restype = ctypes.c_void_p
    for name in ("QueryProcessCycleTime", "QueryThreadCycleTime"):
        getattr(kernel32, name).argtypes = [ctypes.c_void_p, ctypes.c_void_p]
    kernel32.SetThreadAffinityMask.argtypes = [ctypes.c_void_p, ctypes.c_size_t]
    kernel32.SetThreadAffinityMask.restype = ctypes.c_size_t

    rates = []
    print("CPU  process MHz  thread MHz  rounds (process)")
    for cpu in range(64):
        if not kernel32.SetThreadAffinityMask(kernel32.GetCurrentThread(), 1 << cpu):
            continue
        time.sleep(0.01)
        rounds = [measure(kernel32, arguments.milliseconds) for _ in range(arguments.rounds)]
        process, thread = (max(values) for values in zip(*rounds))
        rates.append(process)
        listed = " ".join(f"{value:.1f}" for value, _ in rounds)
        print(f"{cpu:3}  {process:11.2f}  {thread:10.2f}  {listed}")
    low, high = min(rates), max(rates)
    print(f"lowest {low:.2f} MHz, highest {high:.2f} MHz, apart by {100 * (high / low - 1):.3f}%")
    return 0


if __name__ == "__main__":
    sys.exit(main())
