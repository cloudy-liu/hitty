"""Record VT input from a foreground console program in a disposable test pane."""

import ctypes
import msvcrt
from pathlib import Path
import time


def main():
    console = ctypes.WinDLL("kernel32", use_last_error=True)
    handle = ctypes.c_void_p(msvcrt.get_osfhandle(0))
    original = ctypes.c_ulong()
    if not console.GetConsoleMode(handle, ctypes.byref(original)):
        raise ctypes.WinError(ctypes.get_last_error())
    # Disable processed, line and echo input. Read virtual terminal sequences.
    if not console.SetConsoleMode(handle, (original.value & ~0x07) | 0x0200):
        raise ctypes.WinError(ctypes.get_last_error())
    try:
        # Bracketed paste and Kitty disambiguation, like a foreground TUI.
        print("\x1b[?2004h\x1b[>1uPREVIEW_VT_READY", flush=True)
        payload = ""
        deadline = time.monotonic() + 20
        while time.monotonic() < deadline:
            if not msvcrt.kbhit():
                time.sleep(0.02)
                continue
            payload += msvcrt.getwch()
            if payload.endswith("!"):
                break
        Path("vt-input.bin").write_bytes(payload.encode("utf8"))
    finally:
        console.SetConsoleMode(handle, original)
        print("\x1b[<u\x1b[?2004lPREVIEW_VT_DONE", flush=True)


if __name__ == "__main__":
    main()
